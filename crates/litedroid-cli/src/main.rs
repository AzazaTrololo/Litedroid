//! `litedroid`: the command line around litedroid-core.

use std::error::Error;
use std::io::{self, IsTerminal, Write};
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;
use std::{env, fs, path};

use clap::{Args, Parser, Subcommand, ValueEnum};
use litedroid_api::Setup;
use litedroid_core::{
    Battery, Change, CoreError, Exit, Manager, Motion, Network, NewPhone, Phone, Place, Proxied,
    Proxy, Route, Settings, Start, Started, State, Turn, spawn_player,
};
use litedroid_engine::{Attached, Engine, GoogleEngine, close_own_console, has_own_console, own};
use litedroid_profiles::Profile;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::runtime::Runtime;

/// Where the API answers unless told otherwise.
const PORT: u16 = 7317;
const NO_DEVICES: &str = "no real phone is attached; connect one with a cable and turn on \
                          USB debugging in its developer options";
/// What another engine means for the phones.
const ONCE: &str = "each phone then boots from scratch once, which closes its open apps";

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[derive(Parser)]
#[command(name = "litedroid", version, about = "Light Android phones for testing on Windows")]
struct Cli {
    /// Print the result as JSON
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Show the phone models that can be imitated
    Profiles,
    /// Add, show or delete a phone model of your own
    Profile {
        #[command(subcommand)]
        action: ProfileAction,
    },
    /// Show real phones attached to this computer
    Devices,
    /// Read the model of a real phone and add it to the profiles.
    ///
    /// Nothing is changed on the phone, and nothing personal is read: no
    /// serial number, IMEI, phone number, accounts or apps.
    Collect {
        /// From `litedroid devices`; not needed if only one phone is attached
        serial: Option<String>,
    },
    /// Show Android versions and whether they are installed
    Images,
    /// Create a phone and prepare it, takes a few minutes
    Create {
        name: String,
        /// Model id from `litedroid profiles`, or a path to a .toml file
        #[arg(long, default_value = "pixel8")]
        profile: String,
        #[arg(long, default_value_t = 17)]
        android: u32,
        /// Memory of the phone in MB
        #[arg(long, default_value_t = 2048)]
        ram: u32,
        /// Cores of its processor, 2 to 8; with 4 it is quicker, but needs more of
        /// the computer
        #[arg(long, default_value_t = 2)]
        cores: u32,
        /// Phone number that apps see, like +380671234567; random if not given
        #[arg(long)]
        number: Option<String>,
        /// Proxy for everything it sends, from its first start on; - reads it from the input
        #[arg(long)]
        proxy: Option<String>,
        /// Let Google's apps download through the proxy in the background, too;
        /// otherwise they do not, and apps see a network that costs money
        #[arg(long, requires = "proxy")]
        full: bool,
    },
    /// Make a new phone with the apps, files and settings of a stopped one
    Copy {
        from: String,
        name: String,
        /// Keep the identifiers of the original: takes seconds, but apps
        /// cannot tell the two phones apart
        #[arg(long)]
        same: bool,
    },
    /// Give a stopped phone new identifiers and keep its apps and files
    Renew { name: String },
    /// Show all phones
    List,
    /// Start a phone and wait until it is ready
    Start {
        name: String,
        /// Run without a window
        #[arg(long)]
        headless: bool,
        /// Boot Android from scratch instead of resuming the saved state
        #[arg(long)]
        cold: bool,
        /// Let apps become root, until `litedroid root <name> off`
        #[arg(long)]
        root: bool,
        /// Let Android open its connections itself, until `litedroid direct <name> off`
        #[arg(long)]
        direct: bool,
    },
    /// Let Android open its connections itself, so that servers see a phone and
    /// not Windows; from the next start, needs `litedroid adapters install`
    Direct {
        name: String,
        #[arg(value_enum)]
        switch: Switch,
    },
    /// Send everything a phone says through a proxy; without an address, check it.
    ///
    /// The phone takes language, time zone and place from where the proxy ends.
    /// It does not start if the proxy does not work.
    Proxy {
        name: String,
        /// socks5://user:password@host:port or host:port:user:password, http if
        /// there is no scheme; - reads it from the input. `off` goes without it
        /// but remembers it, `on` takes it again, `forget` erases it. `full` lets
        /// Google's apps download through it in the background, too, `saving`
        /// keeps them from that
        address: Option<String>,
        /// Leave language, time zone and place as they are
        #[arg(long, requires = "address")]
        no_follow: bool,
    },
    /// Show, install or remove the network adapters for `direct`
    Adapters {
        #[command(subcommand)]
        action: Option<AdaptersAction>,
    },
    /// Show, install or remove the newer engine of Google that litedroid keeps
    /// for itself; with the one of the SDK phones get slow after a while
    Engine {
        #[command(subcommand)]
        action: Option<EngineAction>,
    },
    /// Connect a phone with an adapter; started together with the phone
    #[command(hide = true)]
    Router { adapter: u8, port: u16, process: u32, avd: PathBuf },
    /// Let apps become root with `su`, or end it; works at once
    Root {
        name: String,
        #[arg(value_enum)]
        switch: Switch,
    },
    /// Save the state of a phone and close it
    Stop { name: String },
    /// Close a phone and start it again, for example with another proxy
    ///
    /// It goes on as it is if its proxy does not work.
    Restart {
        name: String,
        /// Run without a window
        #[arg(long)]
        headless: bool,
        /// Boot Android from scratch instead of resuming the saved state
        #[arg(long)]
        cold: bool,
    },
    /// Install an app from an APK file
    Install { name: String, apk: PathBuf },
    /// Run a command inside Android
    Shell {
        name: String,
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
    /// Put a phone somewhere on the map, or move it along a route
    Gps(Gps),
    /// Set the battery level, or let the battery live by itself
    Battery {
        name: String,
        #[arg(long, value_parser = clap::value_parser!(u8).range(0..=100), required_unless_present = "auto")]
        level: Option<u8>,
        #[arg(long)]
        charging: bool,
        /// It runs down and is charged again by itself, as it does on a new phone
        #[arg(long, conflicts_with_all = ["level", "charging"])]
        auto: bool,
    },
    /// Choose the network the phone is on
    Network {
        name: String,
        #[arg(long = "type", value_enum)]
        kind: NetworkKind,
    },
    /// Choose how the phone is held, for its motion sensors
    Motion {
        name: String,
        #[arg(long, value_enum)]
        mode: MotionMode,
    },
    /// Turn the phone in your hands
    Rotate {
        name: String,
        #[arg(long, value_enum)]
        to: TurnTo,
    },
    /// Show a picture or a video to the cameras of the phone
    #[command(group = clap::ArgGroup::new("what").required(true).args(["picture", "default"]))]
    Camera {
        name: String,
        /// jpg, png, mp4, webm, mkv or mov
        #[arg(long)]
        picture: Option<PathBuf>,
        /// Back to the virtual room
        #[arg(long)]
        default: bool,
    },
    /// Set the language and the time zone
    #[command(group = clap::ArgGroup::new("what").required(true).multiple(true).args(["language", "timezone"]))]
    Locale {
        name: String,
        /// For example uk-UA
        #[arg(long)]
        language: Option<String>,
        /// For example Europe/Kyiv
        #[arg(long)]
        timezone: Option<String>,
    },
    /// Answer HTTP requests on this computer until stopped with Ctrl+C
    Serve {
        #[arg(long, default_value_t = PORT)]
        port: u16,
    },
    /// Open the window; phones go on running after it is closed
    Ui,
    /// Keep a phone moving; started by other commands when needed
    #[command(hide = true)]
    Play { name: String },
    /// Show the end of the emulator log
    Logs { name: String },
    /// Erase everything on a phone and prepare it again
    Reset {
        name: String,
        /// Do not ask
        #[arg(long)]
        yes: bool,
    },
    /// Delete a phone with all its data
    Delete {
        name: String,
        /// Do not ask
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand)]
enum ProfileAction {
    /// Add a .toml file, or replace your own profile with the same id.
    ///
    /// A report of the app Chek VM from a real phone, a .json file, is good as
    /// well: it completes the model with what only an app sees, like the range
    /// of the sensors, or adds it. Nothing about the owner is taken.
    Add { file: PathBuf },
    /// Print a profile as a .toml file
    Show { id: String },
    /// Delete a profile of your own; phones made from it stay as they are
    Delete {
        id: String,
        /// Do not ask
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand)]
enum EngineAction {
    /// Download it from Google, 432 MB; it takes 1.1 GB on the disk
    Install {
        /// Do not ask
        #[arg(long)]
        yes: bool,
    },
    /// Remove it; phones use the engine of the SDK again
    Remove {
        /// Do not ask
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand)]
enum AdaptersAction {
    /// Add eight adapters to Windows, or those of them that are missing; asks for the rights of an administrator
    Install {
        /// How many there should be, up to 15; as many phones can use them at once
        #[arg(long, default_value_t = litedroid_api::FIRST_ADAPTERS, value_parser = clap::value_parser!(u8).range(1..=i64::from(litedroid_api::MOST_ADAPTERS)))]
        count: u8,
        /// Do not ask
        #[arg(long)]
        yes: bool,
    },
    /// Remove them and everything that came with them
    Remove {
        /// Do not ask
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Args)]
#[command(group = clap::ArgGroup::new("where").required(true).args(["point", "route"]))]
struct Gps {
    name: String,
    /// Latitude and longitude, for example 50.4501,30.5234
    #[arg(long, value_parser = parse_point, allow_hyphen_values = true)]
    point: Option<(f64, f64)>,
    /// Track to follow, a .gpx file
    #[arg(long)]
    route: Option<PathBuf>,
    /// Metres above the sea
    #[arg(long, allow_hyphen_values = true, requires = "point", default_value_t = 0.0)]
    altitude: f64,
    /// Degrees clockwise from north
    #[arg(long, requires = "point", default_value_t = 0.0)]
    bearing: f64,
    /// km/h; for a route it replaces the recorded pace
    #[arg(long)]
    speed: Option<f64>,
    /// Start the route again when it ends
    #[arg(long, requires = "route")]
    repeat: bool,
}

#[derive(Clone, Copy, ValueEnum)]
enum Switch {
    On,
    Off,
}

#[derive(Clone, Copy, ValueEnum)]
enum NetworkKind {
    Wifi,
    #[value(name = "5g")]
    FiveG,
    Lte,
    #[value(name = "3g")]
    ThreeG,
    None,
}

#[derive(Clone, Copy, ValueEnum)]
enum MotionMode {
    /// Lies on a table
    Still,
    /// Held in a hand
    Hand,
    /// Carried by a walking person
    Walk,
}

#[derive(Clone, Copy, ValueEnum)]
enum TurnTo {
    Portrait,
    Landscape,
    ReversePortrait,
    ReverseLandscape,
}

/// What to show: text for people, a value for scripts.
struct Answer {
    text: String,
    json: Value,
    code: u8,
}

impl Answer {
    fn new(text: impl Into<String>, json: Value) -> Self {
        Self { text: text.into(), json, code: 0 }
    }
}

fn main() -> ExitCode {
    // Before any child starts: the emulator and the adb server outlive us.
    litedroid_engine::keep_stdio_private();
    let cli = Cli::parse();
    let (text, code) = match run(&cli) {
        Ok(answer) if cli.json => (answer.json.to_string(), answer.code),
        Ok(answer) => (answer.text, answer.code),
        Err(error) if cli.json => (json!({ "error": error.to_string() }).to_string(), 1),
        Err(error) => {
            eprintln!("error: {error}");
            if has_own_console() && io::stderr().is_terminal() {
                eprintln!("Press Enter to close this window.");
                let _ = io::stdin().read_line(&mut String::new());
            }
            return ExitCode::FAILURE;
        }
    };
    // The reader may have gone away (`| head`), which is not our problem.
    let _ = writeln!(io::stdout(), "{}", text.trim_end());
    ExitCode::from(code)
}

fn run(cli: &Cli) -> Result<Answer> {
    let sdk = sdk_folder()?;
    let (data, engines) = (data_folder()?, data_folder()?.join("engine"));
    let engine = GoogleEngine::new(sdk.clone()).with_own(engines.clone());
    let manager = Manager::new(engine, sdk.clone(), data);
    let progress = |step: &str| eprintln!("{step}...");
    let clock = Instant::now();
    Ok(match &cli.command {
        Command::Profiles => show_profiles(&manager)?,
        Command::Profile { action } => change_profiles(cli, &manager, action)?,
        Command::Devices => show_devices(&manager)?,
        Command::Collect { serial } => {
            let serial = match serial {
                Some(serial) => serial.clone(),
                None => only_device(&manager)?,
            };
            let profile = manager.collect(&serial)?;
            let id = &profile.device.id;
            Answer::new(
                format!(
                    "{}\nCreate a phone like it with: litedroid create <name> --profile {id}",
                    line(&profile, true)
                ),
                json!(profile),
            )
        }
        Command::Images => show_images(&sdk),
        Command::Create { name, profile, android, ram, cores, number, proxy, full } => {
            let address = proxy.as_deref().map(read_proxy).transpose()?;
            let proxied = |address| Proxied { address, follow: true, saving: !full, exit: None };
            let proxy = address.map(proxied);
            let mut profile = find_profile(&manager, profile)?;
            if let Some(number) = number {
                profile = profile.with_number(number)?;
            }
            let new = NewPhone { profile, android: *android, ram_mb: *ram, cores: *cores, proxy };
            if let Some(real) = new.profile.hardware.as_ref().filter(|h| h.ram_mb != *ram) {
                let model = &new.profile.device.model;
                eprintln!(
                    "note: apps will see {ram} MB of memory, a real {model} has {}",
                    real.ram_mb
                );
            }
            let warnings = manager.create(name, &new, &progress)?;
            let seconds = clock.elapsed().as_secs();
            let note = listed(&warnings);
            Answer::new(
                format!(
                    "{name} is ready ({seconds} s). Start it with: litedroid start {name}{note}"
                ),
                json!({ "name": name, "seconds": seconds, "warnings": warnings }),
            )
        }
        Command::Copy { from, name, same } => {
            let warnings = manager.copy(from, name, *same, &progress)?;
            Answer::new(
                format!("{name} is a copy of {from}{}", listed(&warnings)),
                json!({ "name": name, "from": from, "warnings": warnings }),
            )
        }
        Command::Renew { name } => {
            let warnings = manager.renew(name, &progress)?;
            Answer::new(
                format!("{name} has new identifiers{}", listed(&warnings)),
                json!({ "name": name, "warnings": warnings }),
            )
        }
        Command::List => show_phones(&manager.list()?),
        Command::Root { name, switch } => {
            let on = matches!(switch, Switch::On);
            let text = if on { "apps can become root" } else { "no root for apps" };
            changed(name, text, manager.change(name, Change::Root(on))?)
        }
        Command::Direct { name, switch } => {
            let on = matches!(switch, Switch::On);
            let running = manager.set_direct(name, on)?;
            let what =
                if on { "Android opens its connections itself" } else { "the usual network" };
            let after = if running { "after a stop and a start" } else { "from its next start" };
            Answer::new(
                format!("{name}: {what} ({after}, which boots Android afresh)"),
                json!({ "name": name, "applied": false }),
            )
        }
        Command::Proxy { name, address: None, .. } => {
            let proxied = manager.settings(name)?.proxy;
            let proxied = proxied.ok_or_else(|| format!("{name} has no proxy"))?;
            let exit = manager.look(&proxied.address)?;
            Answer::new(format!("{name} is seen as {}", place_of(&exit)), json!(exit))
        }
        Command::Proxy { name, address: Some(address), no_follow } => {
            let running = match address.as_str() {
                "off" => manager.use_proxy(name, false)?,
                "on" => manager.use_proxy(name, true)?,
                "forget" => manager.set_proxy(name, None)?,
                "full" => manager.save_traffic(name, false)?,
                "saving" => manager.save_traffic(name, true)?,
                address => {
                    let (address, follow) = (read_proxy(address)?, !no_follow);
                    let Settings { proxy, spare_proxy, .. } = manager.settings(name)?;
                    let saving = proxy.or(spare_proxy).is_none_or(|known| known.saving);
                    let proxied = Proxied { address, follow, saving, exit: None };
                    manager.set_proxy(name, Some(proxied))?
                }
            };
            let what = match manager.settings(name)?.proxy {
                Some(Proxied { saving: false, .. }) => "everything goes through the proxy",
                Some(_) => "everything goes through the proxy, without downloads of Google's apps",
                None => "no proxy",
            };
            let restart = format!("after `litedroid restart {name}`");
            let after = if running { restart } else { "from its next start".to_string() };
            Answer::new(
                format!("{name}: {what} ({after})"),
                json!({ "name": name, "applied": false }),
            )
        }
        Command::Adapters { action } => adapters(cli, action.as_ref())?,
        Command::Engine { action } => {
            let place = engines.display().to_string();
            match action {
                None => {}
                Some(EngineAction::Install { yes }) => {
                    confirm(cli, *yes, &format!("download 432 MB from Google; {ONCE}"), &place)?;
                    own::install(&sdk, &engines, &progress)?;
                }
                Some(EngineAction::Remove { yes }) => {
                    confirm(cli, *yes, &format!("remove the newer engine; {ONCE}"), &place)?;
                    own::remove(&engines)?;
                }
            }
            show_engine(&manager)
        }
        Command::Router { adapter, port, process, avd } => {
            litedroid_engine::route(*adapter, *port, *process, avd.clone())?;
            Answer::new("", json!({}))
        }
        Command::Start { name, headless, cold, root, direct } => {
            let (root, direct) = (root.then_some(true), direct.then_some(true));
            let start = Start { headless: *headless, cold: *cold, root, direct };
            let started = manager.start(name, start, &progress)?;
            spawn_player(name)?;
            begun(name, &started, clock)
        }
        Command::Restart { name, headless, cold } => {
            let start = Start { headless: *headless, cold: *cold, root: None, direct: None };
            let started = manager.restart(name, start, &progress)?;
            spawn_player(name)?;
            begun(name, &started, clock)
        }
        Command::Stop { name } => {
            let stopped = manager.stop(name, &progress)?;
            let text = if stopped { "stopped" } else { "was not running" };
            Answer::new(format!("{name} {text}"), json!({ "name": name, "stopped": stopped }))
        }
        Command::Install { name, apk } => {
            manager.install(name, apk)?;
            Answer::new(
                format!("{} installed on {name}", apk.display()),
                json!({ "name": name, "apk": apk }),
            )
        }
        Command::Shell { name, command } => {
            let output = manager.shell(name, &command.join(" "))?;
            Answer {
                json: json!({ "code": output.code, "output": output.text }),
                text: output.text,
                code: u8::try_from(output.code).unwrap_or(1),
            }
        }
        Command::Gps(gps) => move_phone(&manager, gps)?,
        Command::Battery { name, level: None, .. } => {
            let running = manager.free_battery(name)?;
            spawn_player(name)?;
            changed(name, "the battery lives by itself", running)
        }
        Command::Battery { name, level: Some(level), charging, .. } => {
            let battery = Battery { level: *level, charging: *charging };
            let text = format!("battery {level}%{}", if *charging { ", charging" } else { "" });
            changed(name, &text, manager.change(name, Change::Battery(battery))?)
        }
        Command::Network { name, kind } => {
            let (network, text) = match kind {
                NetworkKind::Wifi => (Network::Wifi, "network Wi-Fi"),
                NetworkKind::FiveG => (Network::FiveG, "network 5G"),
                NetworkKind::Lte => (Network::Lte, "network LTE"),
                NetworkKind::ThreeG => (Network::ThreeG, "network 3G"),
                NetworkKind::None => (Network::Offline, "no network"),
            };
            changed(name, text, manager.change(name, Change::Network(network))?)
        }
        Command::Motion { name, mode } => {
            let (motion, text) = match mode {
                MotionMode::Still => (Motion::Still, "lies still"),
                MotionMode::Hand => (Motion::Hand, "held in a hand"),
                MotionMode::Walk => (Motion::Walk, "carried on a walk"),
            };
            let running = manager.set_motion(name, motion)?;
            spawn_player(name)?;
            changed(name, text, running)
        }
        Command::Rotate { name, to } => {
            let (turn, text) = match to {
                TurnTo::Portrait => (Turn::Portrait, "held upright"),
                TurnTo::Landscape => (Turn::Landscape, "held in landscape"),
                TurnTo::ReversePortrait => (Turn::ReversePortrait, "held upside down"),
                TurnTo::ReverseLandscape => (Turn::ReverseLandscape, "held in reverse landscape"),
            };
            changed(name, text, manager.set_turn(name, turn)?)
        }
        Command::Camera { name, picture, .. } => {
            let running = manager.change(name, Change::Picture(picture.clone()))?;
            let shown = picture.as_ref().map(|p| p.display().to_string());
            let text = format!("cameras show {}", shown.as_deref().unwrap_or("the virtual room"));
            changed(name, &text, running)
        }
        Command::Locale { name, language, timezone } => {
            let mut running = false;
            let mut parts = Vec::new();
            if let Some(tag) = language {
                running = manager.change(name, Change::Language(tag.clone()))?;
                parts.push(format!("language {tag}"));
            }
            if let Some(zone) = timezone {
                running = manager.change(name, Change::Timezone(zone.clone()))?;
                parts.push(format!("time zone {zone}"));
            }
            changed(name, &parts.join(", "), running)
        }
        Command::Serve { port } => serve(manager, sdk, *port)?,
        Command::Ui => show_window(manager, sdk)?,
        Command::Play { name } => {
            manager.play(name)?;
            Answer::new("", json!({ "name": name }))
        }
        Command::Logs { name } => show_log(&manager.log_path(name)?)?,
        Command::Reset { name, yes } => {
            let what = format!("erase all data of {name}");
            confirm(cli, *yes, &what, &place(&manager, name)?)?;
            let warnings = manager.reset(name, &progress)?;
            let note = listed(&warnings);
            Answer::new(
                format!("{name} is clean and ready{note}"),
                json!({ "name": name, "warnings": warnings }),
            )
        }
        Command::Delete { name, yes } => {
            confirm(cli, *yes, &format!("delete {name}"), &place(&manager, name)?)?;
            manager.delete(name)?;
            Answer::new(format!("{name} deleted"), json!({ "name": name }))
        }
    })
}

fn show_engine(manager: &Manager<GoogleEngine>) -> Answer {
    let own = manager.engine().builds().contains(&Some(own::BUILD));
    let version = own::VERSION;
    let text = if own {
        format!("phones use the engine {version} of litedroid")
    } else {
        format!(
            "phones use the engine of the Android SDK and may get slow after a while; \
             get {version} with `litedroid engine install`"
        )
    };
    Answer::new(text, json!({ "own": own.then_some(version) }))
}

fn adapters(cli: &Cli, action: Option<&AdaptersAction>) -> Result<Answer> {
    let place = r"C:\Program Files\litedroid";
    match action {
        None => {}
        Some(AdaptersAction::Install { count, yes }) => {
            let what = format!(
                "add a driver of OpenVPN, network adapters until there are {count} and an address translation to Windows"
            );
            confirm(cli, *yes, &what, place)?;
            litedroid_net::install(*count)?;
        }
        Some(AdaptersAction::Remove { yes }) => {
            if litedroid_net::adapters().into_iter().any(litedroid_net::is_busy) {
                return Err("an adapter is in use; stop the phones with the direct network".into());
            }
            confirm(cli, *yes, "remove the network adapters of litedroid from Windows", place)?;
            // Else the window would offer them again.
            litedroid_api::remember_adapters(&data_folder()?)?;
            litedroid_net::remove()?;
        }
    }
    let numbers = litedroid_net::adapters();
    let text = match numbers.len() {
        0 => "no adapters; add them with `litedroid adapters install`".to_string(),
        count => format!("{count} adapters; as many phones can have the direct network at once"),
    };
    Ok(Answer::new(text, json!({ "adapters": numbers })))
}

fn begun(name: &str, started: &Started, clock: Instant) -> Answer {
    let port = started.port;
    let mut note = String::new();
    if started.recovered {
        note += "\nIts saved state did not respond, so Android was booted afresh; apps and files are kept.";
    }
    if let Some(exit) = &started.exit {
        note += &format!("\nSeen as {}", place_of(exit));
    }
    note += &listed(&started.warnings);
    let seconds = (clock.elapsed().as_secs_f64() * 10.0).round() / 10.0;
    Answer::new(
        format!("{name} is running as emulator-{port} ({seconds} s){note}"),
        json!({ "name": name, "port": port, "serial": format!("emulator-{port}"), "seconds": seconds, "recovered": started.recovered, "warnings": started.warnings, "exit": started.exit }),
    )
}

/// A proxy as people write it. Other programs can read our arguments, so the
/// password may come through the input as well.
fn read_proxy(text: &str) -> Result<Proxy> {
    if text != "-" {
        return Ok(text.parse()?);
    }
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    Ok(line.trim().parse()?)
}

fn place_of(exit: &Exit) -> String {
    let place = exit
        .place
        .as_ref()
        .map(|place| format!(", {} {}, {}", place.country, place.city, place.timezone));
    format!("{}{}", exit.ip, place.unwrap_or_default())
}

fn listed(warnings: &[String]) -> String {
    warnings.iter().map(|warning| format!("\nwarning: {warning}")).collect()
}

fn setup(manager: Manager<GoogleEngine>, sdk: PathBuf) -> Result<Setup<GoogleEngine>> {
    let data = data_folder()?;
    let token = litedroid_api::token::load_or_create(&data)?;
    let page = Some(litedroid_ui::PAGE);
    let installer = Box::new(litedroid_net::install);
    Ok(Setup {
        manager,
        sdk,
        data,
        token,
        page,
        player: spawn_player,
        installer,
        offer_adapters: false,
    })
}

/// The port is taken before anything is shown, so that a taken one is an error.
fn listen(runtime: &Runtime, port: u16) -> io::Result<TcpListener> {
    runtime.block_on(TcpListener::bind((Ipv4Addr::LOCALHOST, port)))
}

fn serve(manager: Manager<GoogleEngine>, sdk: PathBuf, port: u16) -> Result<Answer> {
    let runtime = Runtime::new()?;
    let setup = setup(manager, sdk)?;
    let listener = listen(&runtime, port).map_err(|error| {
        format!(
            "cannot listen on 127.0.0.1:{port}, maybe an open litedroid window already does: {error}"
        )
    })?;
    eprintln!("listening on http://{}/v1", listener.local_addr()?);
    eprintln!("the token is in {}", litedroid_api::token::path(&setup.data).display());
    runtime.block_on(litedroid_api::serve(setup, listener))?;
    Ok(Answer::new("", json!({})))
}

fn show_window(manager: Manager<GoogleEngine>, sdk: PathBuf) -> Result<Answer> {
    let runtime = Runtime::new()?;
    // Only here, where somebody can answer.
    let setup = Setup { offer_adapters: true, ..setup(manager, sdk)? };
    // Scripts find an open window at the usual port. A second window takes any.
    let listener = listen(&runtime, PORT).or_else(|_| listen(&runtime, 0))?;
    let address = listener.local_addr()?.to_string();
    let (token, cache) = (setup.token.clone(), setup.data.join("window"));
    runtime.spawn(litedroid_api::serve(setup, listener));
    litedroid_ui::open(&address, &token, &cache, close_own_console).map_err(|e| e.to_string())?;
    // This waits for work that has begun, like preparing a new phone.
    drop(runtime);
    Ok(Answer::new("", json!({})))
}

fn move_phone(manager: &Manager<GoogleEngine>, gps: &Gps) -> Result<Answer> {
    let name = &gps.name;
    if let Some(file) = &gps.route {
        let text = fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
        let route = Route::from_gpx(&text, gps.speed, gps.repeat)?;
        let running = manager.set_route(name, &route)?;
        spawn_player(name)?;
        let minutes = route.seconds() / 60.0;
        let text = format!("route of {} points, {minutes:.1} min", route.stops.len());
        return Ok(changed(name, &text, running));
    }
    let (latitude, longitude) = gps.point.ok_or("give --point or --route")?;
    let speed = gps.speed.unwrap_or(0.0) / 3.6;
    let (altitude, bearing) = (gps.altitude, gps.bearing);
    let place = Place { latitude, longitude, altitude, speed, bearing };
    let running = manager.change(name, Change::Place(place))?;
    Ok(changed(name, &format!("position {latitude}, {longitude}"), running))
}

fn changed(name: &str, what: &str, running: bool) -> Answer {
    let when = if running { "" } else { " (from its next start)" };
    Answer::new(format!("{name}: {what}{when}"), json!({ "name": name, "applied": running }))
}

fn parse_point(text: &str) -> std::result::Result<(f64, f64), String> {
    let number = |part: &str| part.trim().parse::<f64>().ok();
    let pair = text.split_once(',').and_then(|(a, b)| Some((number(a)?, number(b)?)));
    pair.ok_or_else(|| "write it as latitude,longitude, for example 50.4501,30.5234".to_string())
}

fn sdk_folder() -> Result<PathBuf> {
    ["ANDROID_HOME", "ANDROID_SDK_ROOT"]
        .iter()
        .find_map(|name| env::var_os(name).filter(|value| !value.is_empty()).map(PathBuf::from))
        .or_else(|| Some(PathBuf::from(env::var_os("LOCALAPPDATA")?).join("Android").join("Sdk")))
        .ok_or_else(|| "Android SDK not found; set ANDROID_HOME".into())
}

fn data_folder() -> Result<PathBuf> {
    let folder = env::var_os("LITEDROID_DATA")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(env::var_os("LOCALAPPDATA")?).join("litedroid")))
        .ok_or("no folder for phones; set LITEDROID_DATA")?;
    // Engines are recognized by it, and they may be asked from another folder.
    Ok(path::absolute(folder)?)
}

fn find_profile(manager: &Manager<GoogleEngine>, wanted: &str) -> Result<Profile> {
    if wanted.ends_with(".toml") {
        let text = fs::read_to_string(wanted).map_err(|e| format!("{wanted}: {e}"))?;
        return Ok(Profile::parse(&text).map_err(|e| format!("{wanted}: {e}"))?);
    }
    let shelf = manager.shelf();
    match shelf.find(wanted) {
        Err(error @ CoreError::UnknownProfile(_)) => {
            let ids: Vec<String> = shelf.list()?.into_iter().map(|k| k.profile.device.id).collect();
            Err(format!("{error}: {}; or give a .toml file", ids.join(", ")).into())
        }
        other => Ok(other?),
    }
}

fn show_profiles(manager: &Manager<GoogleEngine>) -> Result<Answer> {
    let known = manager.shelf().list()?;
    let lines: Vec<String> = known.iter().map(|known| line(&known.profile, known.own)).collect();
    let profiles: Vec<&Profile> = known.iter().map(|known| &known.profile).collect();
    Ok(Answer::new(lines.join("\n"), json!(profiles)))
}

fn line(profile: &Profile, own: bool) -> String {
    let (d, s) = (&profile.device, &profile.screen);
    let versions: Vec<String> = d.android.iter().map(u32::to_string).collect();
    format!(
        "{:<20} {} {}, {}x{}, Android {}{}",
        d.id,
        d.manufacturer,
        d.model,
        s.width,
        s.height,
        versions.join(", "),
        if own { ", your own" } else { "" }
    )
}

fn change_profiles(
    cli: &Cli,
    manager: &Manager<GoogleEngine>,
    action: &ProfileAction,
) -> Result<Answer> {
    let shelf = manager.shelf();
    Ok(match action {
        ProfileAction::Add { file } => {
            let in_file = |error: String| format!("{}: {error}", file.display());
            let text = fs::read_to_string(file).map_err(|e| in_file(e.to_string()))?;
            let profile = manager.add_profile(&text).map_err(|e| in_file(e.to_string()))?;
            Answer::new(line(&profile, true), json!(profile))
        }
        ProfileAction::Show { id } => Answer::new(shelf.text(id)?, json!(shelf.find(id)?)),
        ProfileAction::Delete { id, yes } => {
            let text = shelf.text(id)?;
            confirm(cli, *yes, &format!("delete the profile {id}"), &format!("\n{text}\n"))?;
            shelf.remove(id)?;
            Answer::new(format!("profile {id} deleted"), json!({ "id": id }))
        }
    })
}

fn show_devices(manager: &Manager<GoogleEngine>) -> Result<Answer> {
    let devices = manager.devices()?;
    let lines: Vec<String> = devices
        .iter()
        .map(|device| {
            let state = match device.state {
                Attached::Ready => "ready",
                Attached::Unauthorized => "allow USB debugging on its screen",
                Attached::Offline => "does not answer, attach it again",
            };
            format!("{:<24} {:<16} {state}", device.serial, device.model)
        })
        .collect();
    let text = if lines.is_empty() { NO_DEVICES.to_string() } else { lines.join("\n") };
    Ok(Answer::new(text, json!(devices)))
}

fn only_device(manager: &Manager<GoogleEngine>) -> Result<String> {
    match manager.devices()?.as_slice() {
        [] => Err(NO_DEVICES.into()),
        [device] => Ok(device.serial.clone()),
        _ => Err("several phones are attached; choose one from `litedroid devices`".into()),
    }
}

fn show_images(sdk: &Path) -> Answer {
    let images = litedroid_images::installed(sdk);
    let line = |(android, installed): &(u32, bool)| {
        format!("Android {android}  {}", if *installed { "installed" } else { "not installed" })
    };
    let rows: Vec<Value> =
        images.iter().map(|(a, i)| json!({ "android": a, "installed": i })).collect();
    Answer::new(images.iter().map(line).collect::<Vec<_>>().join("\n"), json!(rows))
}

fn show_phones(phones: &[Phone]) -> Answer {
    if phones.is_empty() {
        return Answer::new("no phones yet; make one with: litedroid create <name>", json!([]));
    }
    let line = |phone: &Phone| {
        let state = match &phone.state {
            State::Stopped => "stopped".to_string(),
            State::Starting { port } => format!("starting as emulator-{port}"),
            State::Running { port } => format!("running as emulator-{port}"),
            State::Unready => "not prepared yet, or needs `litedroid reset`".to_string(),
            State::Damaged => "damaged, can only be deleted".to_string(),
            State::Exited => "closed without `stop`, see `litedroid logs`".to_string(),
        };
        let Phone { name, model, android, ram_mb, cores, .. } = phone;
        format!("{name:<20} {model:<16} Android {android}  {ram_mb} MB  {cores} cores  {state}")
    };
    Answer::new(phones.iter().map(line).collect::<Vec<_>>().join("\n"), json!(phones))
}

fn show_log(path: &Path) -> Result<Answer> {
    let bytes = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<&str> = text.lines().collect();
    let tail = lines[lines.len().saturating_sub(40)..].join("\n");
    let json = json!({ "path": path, "tail": tail });
    Ok(Answer::new(format!("{}\n\n{tail}", path.display()), json))
}

/// Where a phone lies and how much it takes.
fn place(manager: &Manager<GoogleEngine>, name: &str) -> Result<String> {
    let folder = manager.folder(name)?;
    let size = manager.engine().used_disk_mb(&folder) as f64 / 1024.0;
    Ok(format!("{} ({size:.1} GB)", folder.display()))
}

fn confirm(cli: &Cli, yes: bool, action: &str, details: &str) -> Result<()> {
    if yes {
        return Ok(());
    }
    if cli.json || !io::stdin().is_terminal() {
        return Err(format!("this would {action}; add --yes to confirm").into());
    }
    eprint!("This will {action}: {details}. Continue? [y/N] ");
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    if matches!(answer.trim(), "y" | "Y" | "yes") { Ok(()) } else { Err("cancelled".into()) }
}
