//! Command-line argument definitions.

use std::path::PathBuf;
use std::time::Duration;

use clap::{Args, Parser, Subcommand, ValueEnum};
use ratv::RemoteButton;

const EXIT_CODES: &str = "\
Exit codes:
  0  Success
  1  Unexpected or internal error
  2  Usage error, or unknown or ambiguous device
  3  Device not found on the network
  4  Not paired, or credentials missing or rejected
  5  Connection failed, timed out, or dropped
  6  The Apple TV rejected the command
  7  Precondition not met (no focused text field, volume unavailable, ...)";

/// Control Apple TVs from the command line and from scripts.
#[derive(Debug, Parser)]
#[command(name = "ratv", version, propagate_version = true, after_long_help = EXIT_CODES)]
pub struct Cli {
    #[command(flatten)]
    pub global: GlobalArgs,
    #[command(subcommand)]
    pub command: Command,
}

/// Options accepted by every command.
#[derive(Debug, Clone, Args)]
pub struct GlobalArgs {
    /// Device to control: alias, name, device id, or hostname.
    #[arg(short, long, env = "RATV_DEVICE", global = true)]
    pub device: Option<String>,

    /// Print machine-readable JSON (NDJSON for streams).
    #[arg(
        long,
        env = "RATV_JSON",
        global = true,
        value_parser = clap::builder::FalseyValueParser::new()
    )]
    pub json: bool,

    /// Time limit for each network operation.
    #[arg(
        short,
        long,
        env = "RATV_TIMEOUT",
        global = true,
        default_value = "10s",
        value_parser = parse_timeout
    )]
    pub timeout: Duration,

    /// Config file holding paired devices.
    #[arg(long, env = "RATV_CONFIG", global = true, value_name = "PATH")]
    pub config: Option<PathBuf>,

    /// Log more detail to stderr (repeat for more).
    #[arg(short, long, action = clap::ArgAction::Count, global = true)]
    pub verbose: u8,

    #[command(flatten)]
    pub connection: ConnectionArgs,
}

/// Connect without a config file by giving the address and credentials directly.
#[derive(Debug, Clone, Args)]
#[command(next_help_heading = "Connection")]
pub struct ConnectionArgs {
    /// Connect to this IP address or hostname instead of a configured device
    /// (takes precedence over --device; the config file is not read).
    #[arg(long, env = "RATV_HOST", global = true)]
    pub host: Option<String>,

    /// Companion Link port (discovered with mDNS when omitted).
    #[arg(long, env = "RATV_COMPANION_PORT", global = true, value_name = "PORT")]
    pub companion_port: Option<u16>,

    /// AirPlay port.
    #[arg(long, env = "RATV_AIRPLAY_PORT", global = true, value_name = "PORT")]
    pub airplay_port: Option<u16>,

    /// Companion Link credentials (pyatv format), overriding the config.
    #[arg(
        long,
        env = "RATV_COMPANION_CREDENTIALS",
        global = true,
        value_name = "CREDENTIALS",
        hide_env_values = true
    )]
    pub companion_credentials: Option<String>,

    /// AirPlay credentials (pyatv format), overriding the config.
    #[arg(
        long,
        env = "RATV_AIRPLAY_CREDENTIALS",
        global = true,
        value_name = "CREDENTIALS",
        hide_env_values = true
    )]
    pub airplay_credentials: Option<String>,
}

/// Top-level commands.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Find Apple TVs on the local network.
    Scan(ScanArgs),
    /// Pair with an Apple TV and save its credentials.
    Pair(PairArgs),
    /// Manage paired devices.
    #[command(subcommand)]
    Device(DeviceCommand),
    /// Stream live state changes until interrupted.
    Watch(WatchArgs),
    /// Run commands from a file or stdin over one connection.
    #[command(long_about = BATCH_HELP)]
    Batch(BatchArgs),
    /// Print a shell completion script.
    Completions {
        /// Shell to generate completions for.
        shell: clap_complete::Shell,
    },
    #[command(flatten)]
    Action(Action),
}

const BATCH_HELP: &str = "\
Run commands from a file or stdin over one connection.

Each line is a ratv command without the leading `ratv`, quoted like a shell
command. Blank lines and lines starting with `#` are ignored, and
`sleep <DURATION>` pauses between steps. Every line is parsed before any is
run, and execution stops at the first failure unless --keep-going is given.

Example:
  printf '%s\\n' 'app launch com.apple.TVWatchList' 'sleep 2s' 'press down select' | ratv batch";

/// Commands that act on a connected device; these are also valid in `batch`.
#[derive(Debug, Clone, Subcommand)]
pub enum Action {
    /// Press remote buttons in order.
    Press(PressArgs),
    /// Read or edit the focused text field.
    Text(TextArgs),
    /// List or launch apps.
    #[command(subcommand)]
    App(AppCommand),
    /// Start playback.
    Play(ViaArgs),
    /// Pause playback.
    Pause(ViaArgs),
    /// Toggle between playing and paused.
    PlayPause(ViaArgs),
    /// Stop playback (AirPlay only).
    Stop(StopArgs),
    /// Skip to the next track or chapter.
    Next(ViaArgs),
    /// Go back to the previous track or chapter.
    Previous(ViaArgs),
    /// Print or change the volume (0-100).
    #[command(allow_negative_numbers = true)]
    Volume(VolumeArgs),
    /// Print or change the power state.
    Power(PowerArgs),
    /// Print what is playing.
    NowPlaying(ViaArgs),
}

/// Which protocol a command uses where both can serve it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
pub enum Via {
    /// Companion Link: fast to connect, covers most commands.
    #[default]
    Companion,
    /// AirPlay media remote: richer now-playing data, stop, and volume state.
    Airplay,
}

#[derive(Debug, Clone, Args)]
pub struct ViaArgs {
    /// Protocol to use.
    #[arg(long, value_enum, default_value_t)]
    pub via: Via,
}

#[derive(Debug, Clone, Args)]
pub struct StopArgs {
    /// Protocol to use; only AirPlay can stop playback.
    #[arg(long, value_enum, default_value_t = Via::Airplay)]
    pub via: Via,
}

#[derive(Debug, Args)]
pub struct ScanArgs {
    /// How long to listen for replies.
    #[arg(short, long, default_value = "3s", value_parser = parse_duration)]
    pub wait: Duration,
    /// Include other AirPlay and Companion devices, such as Macs and speakers.
    #[arg(long)]
    pub all: bool,
}

#[derive(Debug, Args)]
pub struct PairArgs {
    /// Protocol to pair; by default both are paired in turn.
    #[arg(long, value_enum, default_value_t)]
    pub protocol: PairProtocol,
    /// Alias to save the device under (default: derived from its name).
    #[arg(long)]
    pub alias: Option<String>,
    /// Name shown for this remote in the Apple TV's settings.
    #[arg(long, default_value = "ratv")]
    pub client_name: String,
    /// Print the credentials instead of saving them.
    #[arg(long)]
    pub print: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
pub enum PairProtocol {
    #[default]
    All,
    Companion,
    Airplay,
}

#[derive(Debug, Subcommand)]
pub enum DeviceCommand {
    /// List paired devices.
    List,
    /// Show one paired device (default: the selected device).
    Show { alias: Option<String> },
    /// Set the device used when --device is not given.
    Default { alias: String },
    /// Rename a device's alias.
    Rename { alias: String, new_alias: String },
    /// Delete saved credentials (the Apple TV keeps its pairing until removed in
    /// Settings > Remotes and Devices).
    Forget {
        alias: String,
        /// Only forget credentials for this protocol.
        #[arg(long, value_enum)]
        protocol: Option<Via>,
    },
}

#[derive(Debug, Clone, Args)]
pub struct PressArgs {
    /// Buttons to press, in order.
    #[arg(required = true, value_enum)]
    pub buttons: Vec<Button>,
    /// How long to hold each button.
    #[arg(long, default_value = "0s", value_parser = parse_duration)]
    pub hold: Duration,
    /// Pause between presses.
    #[arg(long, default_value = "100ms", value_parser = parse_duration)]
    pub interval: Duration,
}

/// Remote button names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Button {
    Up,
    Down,
    Left,
    Right,
    #[value(aliases = ["ok", "enter"])]
    Select,
    #[value(alias = "back")]
    Menu,
    #[value(alias = "tv")]
    Home,
    #[value(alias = "play_pause")]
    PlayPause,
    #[value(alias = "volume_up")]
    VolumeUp,
    #[value(alias = "volume_down")]
    VolumeDown,
    Mute,
    /// Opens Control Center.
    #[value(alias = "control-center")]
    Power,
    Siri,
    Screensaver,
    Sleep,
    Wake,
    #[value(alias = "channel_up")]
    ChannelUp,
    #[value(alias = "channel_down")]
    ChannelDown,
    Guide,
}

impl From<Button> for RemoteButton {
    fn from(b: Button) -> Self {
        match b {
            Button::Up => Self::Up,
            Button::Down => Self::Down,
            Button::Left => Self::Left,
            Button::Right => Self::Right,
            Button::Select => Self::Select,
            Button::Menu => Self::Menu,
            Button::Home => Self::Home,
            Button::PlayPause => Self::PlayPause,
            Button::VolumeUp => Self::VolumeUp,
            Button::VolumeDown => Self::VolumeDown,
            Button::Mute => Self::Mute,
            Button::Power => Self::Power,
            Button::Siri => Self::Siri,
            Button::Screensaver => Self::Screensaver,
            Button::Sleep => Self::Sleep,
            Button::Wake => Self::Wake,
            Button::ChannelUp => Self::ChannelIncrement,
            Button::ChannelDown => Self::ChannelDecrement,
            Button::Guide => Self::Guide,
        }
    }
}

#[derive(Debug, Clone, Args)]
pub struct TextArgs {
    #[command(subcommand)]
    pub command: Option<TextCommand>,
    /// Wait up to this long for a text field to be focused.
    #[arg(long, global = true, value_parser = parse_duration)]
    pub wait: Option<Duration>,
}

#[derive(Debug, Clone, Subcommand)]
pub enum TextCommand {
    /// Replace the field's text ("-" reads stdin).
    Set {
        #[arg(allow_hyphen_values = true)]
        text: String,
        /// Submit the field afterwards.
        #[arg(long)]
        submit: bool,
    },
    /// Append to the field's text ("-" reads stdin).
    Type {
        #[arg(allow_hyphen_values = true)]
        text: String,
        /// Submit the field afterwards.
        #[arg(long)]
        submit: bool,
    },
    /// Clear the field.
    Clear,
    /// Delete characters before the cursor.
    Delete {
        #[arg(default_value_t = 1)]
        count: usize,
    },
    /// Submit the field, like pressing return.
    Submit,
}

#[derive(Debug, Clone, Subcommand)]
pub enum AppCommand {
    /// List installed apps.
    List,
    /// Launch an app by bundle id, or open a URL.
    Launch(LaunchArgs),
}

#[derive(Debug, Clone, Args)]
#[group(required = true, multiple = false)]
pub struct LaunchArgs {
    /// Bundle id or URL (a value containing "://" is opened as a URL).
    pub target: Option<String>,
    /// Bundle id to launch, e.g. com.netflix.Netflix.
    #[arg(long)]
    pub bundle_id: Option<String>,
    /// URL to open, e.g. a deep link.
    #[arg(long)]
    pub url: Option<String>,
}

#[derive(Debug, Clone, Args)]
pub struct VolumeArgs {
    /// New level (0-100), a change (+N or -N), or up/down to press the remote's
    /// volume buttons. Omit to print the level.
    #[arg(allow_hyphen_values = true)]
    pub level: Option<String>,
    #[command(flatten)]
    pub via: ViaArgs,
}

#[derive(Debug, Clone, Args)]
pub struct PowerArgs {
    /// Omit to print the state: awake, idle, screensaver, asleep, or unknown.
    #[arg(value_enum)]
    pub action: Option<PowerAction>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum PowerAction {
    On,
    Off,
    Toggle,
}

#[derive(Debug, Args)]
pub struct WatchArgs {
    #[command(flatten)]
    pub via: ViaArgs,
    /// Only report these events (default: all the protocol provides).
    #[arg(long, value_enum, value_delimiter = ',')]
    pub events: Vec<WatchEvent>,
}

/// Event kinds reported by `watch`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum WatchEvent {
    /// Playback state and metadata (both protocols).
    NowPlaying,
    /// Power state (Companion).
    Power,
    /// Text field focus and contents (Companion).
    Text,
    /// Available media controls (Companion).
    MediaControls,
    /// Volume level (AirPlay).
    Volume,
}

#[derive(Debug, Args)]
pub struct BatchArgs {
    /// Script to run (default: stdin).
    pub file: Option<PathBuf>,
    /// Run the remaining lines after a failure; exit with the first failure's code.
    #[arg(long)]
    pub keep_going: bool,
}

/// Parse a duration like `2s` or `150ms`; a bare number means seconds.
pub fn parse_duration(s: &str) -> Result<Duration, String> {
    let s = s.trim();
    if let Ok(secs) = s.parse::<f64>() {
        return Duration::try_from_secs_f64(secs).map_err(|e| e.to_string());
    }
    humantime::parse_duration(s).map_err(|e| e.to_string())
}

/// Like [`parse_duration`], but zero is rejected.
fn parse_timeout(s: &str) -> Result<Duration, String> {
    let d = parse_duration(s)?;
    if d.is_zero() {
        return Err("the timeout must be greater than zero".into());
    }
    Ok(d)
}

/// One line of a batch script.
#[derive(Debug, Parser)]
#[command(no_binary_name = true, disable_version_flag = true)]
pub struct BatchLine {
    #[command(subcommand)]
    pub command: BatchCommand,
}

#[derive(Debug, Subcommand)]
pub enum BatchCommand {
    /// Pause before the next line.
    #[command(alias = "wait")]
    Sleep {
        #[arg(value_parser = parse_duration)]
        duration: Duration,
    },
    #[command(flatten)]
    Action(Action),
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
        BatchLine::command().debug_assert();
    }

    #[test]
    fn parses_negative_volume_and_aliases() {
        let cli = Cli::try_parse_from(["ratv", "volume", "-5"]).unwrap();
        let Command::Action(Action::Volume(v)) = cli.command else {
            panic!("expected volume");
        };
        assert_eq!(v.level.as_deref(), Some("-5"));

        let cli = Cli::try_parse_from(["ratv", "press", "back", "ok", "play_pause"]).unwrap();
        let Command::Action(Action::Press(p)) = cli.command else {
            panic!("expected press");
        };
        assert_eq!(p.buttons, [Button::Menu, Button::Select, Button::PlayPause]);
    }

    #[test]
    fn text_wait_before_or_after_subcommand() {
        for argv in [
            &["ratv", "text", "--wait", "5s", "set", "foo"][..],
            &["ratv", "text", "set", "foo", "--wait", "5s"],
        ] {
            let cli = Cli::try_parse_from(argv).unwrap();
            let Command::Action(Action::Text(t)) = cli.command else {
                panic!("expected text");
            };
            assert_eq!(t.wait, Some(Duration::from_secs(5)));
            assert!(matches!(t.command, Some(TextCommand::Set { .. })));
        }
        let cli = Cli::try_parse_from(["ratv", "text", "type", "-x"]).unwrap();
        let Command::Action(Action::Text(t)) = cli.command else {
            panic!("expected text");
        };
        assert!(matches!(t.command, Some(TextCommand::Type { ref text, .. }) if text == "-x"));
    }

    #[test]
    fn durations_and_json_env() {
        assert_eq!(parse_duration("5").unwrap(), Duration::from_secs(5));
        assert_eq!(parse_duration("1.5").unwrap(), Duration::from_millis(1500));
        assert_eq!(parse_duration("150ms").unwrap(), Duration::from_millis(150));
        assert!(parse_duration("-1").is_err());
        assert!(parse_timeout("0s").is_err());
        assert!(
            Cli::try_parse_from(["ratv", "--json", "scan"])
                .unwrap()
                .global
                .json
        );
    }

    #[test]
    fn launch_requires_exactly_one_target() {
        assert!(Cli::try_parse_from(["ratv", "app", "launch"]).is_err());
        assert!(Cli::try_parse_from(["ratv", "app", "launch", "x", "--url", "a://b"]).is_err());
        assert!(Cli::try_parse_from(["ratv", "app", "launch", "--url", "a://b"]).is_ok());
    }

    #[test]
    fn batch_lines_parse() {
        let line = BatchLine::try_parse_from(["sleep", "2s"]).unwrap();
        assert!(matches!(line.command, BatchCommand::Sleep { .. }));
        let line = BatchLine::try_parse_from(["press", "down", "select"]).unwrap();
        assert!(matches!(
            line.command,
            BatchCommand::Action(Action::Press(_))
        ));
        assert!(BatchLine::try_parse_from(["scan"]).is_err());
    }
}
