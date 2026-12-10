//! `jobpilot bot`: the Discord gateway (events in) feeding the blocking bot service. Each message
//! or button press runs on its own thread, as the Python bot ran each handler on its own task,
//! so a long preview never holds up the next message.

use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
    time::{Duration, SystemTime},
};

use twilight_gateway::{Event, EventTypeFlags, Intents, Shard, ShardId, StreamExt as _};
use twilight_model::application::interaction::{Interaction, InteractionData, InteractionType};

use crate::{
    config::Config,
    controllers::cli_controller,
    error::AppResult,
    models::discord::{Action, Attachment, Button, Incoming, Out, Press, PressReply},
    services::{
        bot::{Bot, Route, note},
        bot_llm::CliSteps,
        discord_api::Chat,
        discord_api::RestChat,
        llm::CliText,
        review::WebPages,
        semantic::Embedder,
    },
};

fn incoming(m: &twilight_model::channel::Message) -> Incoming {
    Incoming {
        id: m.id.get(),
        channel_id: m.channel_id.get(),
        author_id: m.author.id.get(),
        author_bot: m.author.bot,
        content: m.content.clone(),
        attachments: m
            .attachments
            .iter()
            .map(|a| Attachment {
                url: a.url.clone(),
                filename: a.filename.clone(),
                content_type: a.content_type.clone().unwrap_or_default(),
            })
            .collect(),
    }
}

fn press(i: &Interaction) -> Option<Press> {
    if i.kind != InteractionType::MessageComponent {
        return None;
    }
    let Some(InteractionData::MessageComponent(data)) = &i.data else {
        return None;
    };
    Some(Press {
        id: i.id.get(),
        token: i.token.clone(),
        channel_id: i.channel.as_ref().map(|c| c.id.get())?,
        user_id: i.author_id()?.get(),
        custom_id: data.custom_id.clone(),
    })
}

/// Runs a handler on its own thread; a panic is logged, never fatal to the bot.
fn spawn(name: &'static str, f: impl FnOnce() + Send + 'static) {
    std::thread::spawn(move || {
        if catch_unwind(AssertUnwindSafe(f)).is_err() {
            note(&format!("{name} handler panicked"));
        }
    });
}

/// Repeats `tick` every 30 seconds on its own thread.
fn every_30s(name: &'static str, tick: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        loop {
            if catch_unwind(AssertUnwindSafe(&tick)).is_err() {
                note(&format!("{name} panicked"));
            }
            std::thread::sleep(Duration::from_secs(30));
        }
    });
}

/// Sends nothing: `--observe` runs beside the Python bot and only logs what it would do.
struct Silent;

impl Chat for Silent {
    fn send(&self, _c: u64, _o: &Out) -> Result<u64, String> {
        Err("observe mode sends nothing".into())
    }
    fn edit_buttons(&self, _c: u64, _m: u64, _b: &[Button]) -> Result<(), String> {
        Err("observe mode".into())
    }
    fn start_thread(&self, _c: u64, _m: u64, _n: &str) -> Result<u64, String> {
        Err("observe mode".into())
    }
    fn typing(&self, _c: u64) {}
    fn reply(&self, _p: &Press, _r: &PressReply) -> Result<(), String> {
        Err("observe mode".into())
    }
    fn download(&self, _u: &str) -> Result<Vec<u8>, String> {
        Err("observe mode".into())
    }
}

/// `observe`: connect beside the live (Python) bot, log each message's route and each press's
/// action, and change nothing: no replies, no pollers, no state writes, no recovery.
pub fn run(cfg: Config, observe: bool) -> AppResult<i32> {
    let token = cfg.var("DISCORD_BOT_TOKEN", "");
    let need = |k: &str| cfg.var(k, "0").parse::<u64>().unwrap_or(0) == 0;
    if token.is_empty() || need("DISCORD_CHANNEL_ID") || need("DISCORD_OWNER_ID") {
        eprintln!("Set DISCORD_BOT_TOKEN, DISCORD_CHANNEL_ID and DISCORD_OWNER_ID in .env");
        return Ok(1);
    }
    let embedder = if observe {
        None
    } else {
        cli_controller::embedder(&cfg).map(|m| Box::new(m) as Box<dyn Embedder>)
    };
    let chat: Arc<dyn Chat> = if observe {
        Arc::new(Silent)
    } else {
        Arc::new(RestChat::new(&token))
    };
    let bot = Arc::new(Bot::new(
        cfg.clone(),
        chat,
        Box::new(CliSteps::from_config(&cfg)),
        Box::new(WebPages::default()),
        Box::new(CliText::from_config(&cfg)),
        embedder,
    )?);

    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    if observe {
        runtime.block_on(gateway(bot, token, true));
        return Ok(1);
    }
    bot.recover()?;
    let b = bot.clone();
    every_30s("report poster", move || {
        if let Err(e) = b.post_new_reports(SystemTime::now()) {
            note(&format!("post error: {e}"));
        }
    });
    if bot.portfolio_channel != 0 {
        let (b, ch) = (bot.clone(), bot.portfolio_channel);
        every_30s("portfolio feed", move || b.feed_tick(ch));
    }

    runtime.block_on(gateway(bot, token, false));
    note("gateway closed");
    Ok(1) // launchd restarts the bot
}

async fn gateway(bot: Arc<Bot>, token: String, observe: bool) {
    let intents = Intents::GUILDS | Intents::GUILD_MESSAGES | Intents::DIRECT_MESSAGES | Intents::MESSAGE_CONTENT;
    let mut shard = Shard::new(ShardId::ONE, token, intents);
    let wanted = EventTypeFlags::READY | EventTypeFlags::MESSAGE_CREATE | EventTypeFlags::INTERACTION_CREATE;
    while let Some(item) = shard.next_event(wanted).await {
        match item {
            Ok(Event::Ready(r)) => note(&format!("discord bot ready as {}#{}", r.user.name, r.user.discriminator())),
            Ok(Event::MessageCreate(m)) => {
                let (b, m) = (bot.clone(), incoming(&m.message));
                if observe {
                    let route = b.route(&m, &b.store.threads());
                    if route != Route::Ignore || m.author_id == b.owner {
                        note(&format!("observe: message in {} -> {}", m.channel_id, route_name(&route)));
                    }
                } else {
                    spawn("message", move || b.on_message(&m));
                }
            }
            Ok(Event::InteractionCreate(i)) => {
                if let Some(p) = press(&i.0) {
                    if observe {
                        let owner = if p.user_id == bot.owner { "owner" } else { "someone else" };
                        note(&format!(
                            "observe: {owner} pressed {:?} in {}",
                            Action::parse(&p.custom_id),
                            p.channel_id
                        ));
                    } else {
                        let b = bot.clone();
                        spawn("button", move || b.on_press(&p));
                    }
                }
            }
            Ok(_) => {}
            Err(e) => note(&format!("gateway: {e}")),
        }
    }
}

/// A route without the message text (the log stays free of drafts and pasted posts).
fn route_name(r: &Route) -> String {
    match r {
        Route::SavePasted { letter, submit, .. } => format!("SavePasted {{ letter: {letter}, submit: {submit} }}"),
        Route::PasteRefused(_) => "PasteRefused".into(),
        other => format!("{other:?}"),
    }
}
