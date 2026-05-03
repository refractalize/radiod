use std::collections::HashMap;

use clap::{Parser, Subcommand};
use zbus::blocking::Connection;
use zbus::proxy;
use zbus::zvariant::OwnedValue;

#[proxy(
    interface = "org.mpris.MediaPlayer2",
    default_service = "org.mpris.MediaPlayer2.radiod",
    default_path = "/org/mpris/MediaPlayer2"
)]
trait MediaPlayer2 {
    fn quit(&self) -> zbus::Result<()>;
}

#[proxy(
    interface = "org.mpris.MediaPlayer2.Player",
    default_service = "org.mpris.MediaPlayer2.radiod",
    default_path = "/org/mpris/MediaPlayer2"
)]
trait Player {
    fn play(&self) -> zbus::Result<()>;
    fn pause(&self) -> zbus::Result<()>;
    fn stop(&self) -> zbus::Result<()>;
    fn play_pause(&self) -> zbus::Result<()>;
    fn open_uri(&self, uri: &str) -> zbus::Result<()>;

    #[zbus(property)]
    fn playback_status(&self) -> zbus::Result<String>;

    #[zbus(property)]
    fn metadata(&self) -> zbus::Result<HashMap<String, OwnedValue>>;
}

#[derive(Parser)]
#[command(name = "radioctl", about = "Control the radiod internet radio daemon")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Start or resume playback
    Play,
    /// Pause playback
    Pause,
    /// Stop playback
    Stop,
    /// Toggle play/pause
    Toggle,
    /// Show current playback status and track info
    Status,
    /// Set the stream URL and start playing immediately
    OpenUri { url: String },
    /// Quit the radiod daemon
    Quit,
}

fn main() {
    let cli = Cli::parse();

    let conn = match Connection::session() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Failed to connect to D-Bus session bus: {e}");
            std::process::exit(1);
        }
    };

    if let Err(e) = run(&conn, cli.command) {
        eprintln!("Error: {e}");
        std::process::exit(1);
    }
}

fn run(conn: &Connection, command: Command) -> zbus::Result<()> {
    match command {
        Command::Play => PlayerProxyBlocking::new(conn)?.play()?,
        Command::Pause => PlayerProxyBlocking::new(conn)?.pause()?,
        Command::Stop => PlayerProxyBlocking::new(conn)?.stop()?,
        Command::Toggle => PlayerProxyBlocking::new(conn)?.play_pause()?,
        Command::OpenUri { url } => PlayerProxyBlocking::new(conn)?.open_uri(&url)?,
        Command::Quit => MediaPlayer2ProxyBlocking::new(conn)?.quit()?,
        Command::Status => {
            let proxy = PlayerProxyBlocking::new(conn)?;
            let status = proxy.playback_status()?;
            let metadata = proxy.metadata()?;
            let url = str_meta(&metadata, "xesam:url");
            let title = str_meta(&metadata, "xesam:title");
            let artist = str_meta(&metadata, "xesam:artist");
            println!("Status: {status}");
            if !url.is_empty() {
                println!("URL:    {url}");
            }
            if !title.is_empty() {
                println!("Track:  {}{}", artist, if !artist.is_empty() { format!(" — {title}") } else { title.clone() });
            }
        }
    }
    Ok(())
}

fn str_meta(metadata: &HashMap<String, OwnedValue>, key: &str) -> String {
    metadata
        .get(key)
        .and_then(|v| String::try_from(v.clone()).ok())
        .unwrap_or_default()
}
