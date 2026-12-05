# ratv-cli

`ratv` controls Apple TVs from the command line, for shell scripts, keybinds,
launchers, and home automation. It is a single binary built on the
[`ratv`](../ratv) protocol crates.

```sh
cargo install ratv-cli
```

## Getting started

```sh
ratv scan                 # find devices on the network
ratv pair                 # pair Companion Link and AirPlay; type the PINs shown on the TV
ratv press down down select
ratv text set "severance" --submit
ratv app launch com.apple.TVWatchList
ratv now-playing --json | jq -r .title
```

Pairing saves credentials to `$XDG_CONFIG_HOME/ratv/config.toml` (default
`~/.config/ratv/config.toml`, mode `0600`). The first paired device becomes the
default; use `-d NAME` or `RATV_DEVICE` to pick another. `ratv device list`
shows what is saved.

To run without a config file, as in containers or Home Assistant, print the
credentials once with `ratv pair --print`, then pass them back:

```sh
export RATV_HOST=192.0.2.10
export RATV_COMPANION_CREDENTIALS=…   # pyatv-compatible format
ratv power on
```

## Commands

| Command                                           | Does                                                                      |
| ------------------------------------------------- | ------------------------------------------------------------------------- |
| `scan`                                            | List Apple TVs found with mDNS (`--all` for every device)                 |
| `pair`, `device`                                  | Pair and manage saved devices                                             |
| `press <BUTTON>...`                               | Press remote buttons (`--hold`, `--interval`)                             |
| `text [set\|type\|clear\|delete\|submit]`         | Read or edit the focused text field (`-` reads stdin, `--wait` for focus) |
| `app list`, `app launch`                          | List apps, launch by bundle id, or open a URL                             |
| `play`, `pause`, `play-pause`, `next`, `previous` | Control playback                                                          |
| `stop`                                            | Stop playback (AirPlay only)                                              |
| `volume [N\|+N\|-N\|up\|down]`                    | Print or change the volume (0–100)                                        |
| `power [on\|off\|toggle]`                         | Print or change the power state                                           |
| `now-playing`                                     | Print what is playing                                                     |
| `watch`                                           | Stream state changes until interrupted                                    |
| `batch [FILE]`                                    | Run one command per line over a single connection                         |
| `completions <SHELL>`                             | Print a shell completion script                                           |

Run `ratv <command> --help` for details.

## Protocols

An Apple TV exposes two control protocols, and each needs its own pairing:

- **Companion Link** connects quickly and handles buttons, text input, apps,
  power, playback, and volume. Every command uses it by default.
- **AirPlay** (Media Remote Protocol) takes longer to set up but reports richer
  now-playing data (artist, album, live position) and volume state, and can stop
  playback.

Commands that both protocols can serve take `--via companion|airplay`. Nothing
switches protocols implicitly.

Companion commands wait for the Apple TV to answer, so a rejected command
exits 6. AirPlay playback commands only wait until the command is sent, because
the protocol has no reply for them.

## Scripting

- Commands that act print nothing on success. Errors and logs go to stderr (`-v`
  for more).
- Tables are aligned with a header on a terminal, and tab-separated with no
  header when piped.
- `--json` (or `RATV_JSON=1`) prints JSON. `watch --json` prints one event per
  line: `{"event":"now-playing","time":"…","data":{…}}`.
- `batch` parses the whole script before running it, so a typo fails without
  side effects:

  ```sh
  ratv batch <<'EOF'
  app launch com.apple.TVWatchList
  sleep 2s
  press down select
  EOF
  ```

### Exit codes

| Code | Meaning                                                          |
| ---- | ---------------------------------------------------------------- |
| 0    | Success                                                          |
| 1    | Unexpected or internal error                                     |
| 2    | Usage error, or unknown or ambiguous device                      |
| 3    | Device not found on the network                                  |
| 4    | Not paired, or credentials missing or rejected                   |
| 5    | Connection failed, timed out, or dropped                         |
| 6    | The Apple TV rejected the command                                |
| 7    | Precondition not met (no focused text field, volume unavailable) |
