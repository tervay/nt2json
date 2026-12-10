# nt2json

A small command-line tool that reads and writes live [NetworkTables](https://docs.wpilib.org/en/stable/docs/software/networktables/index.html) values as JSON. It connects to a robot or a simulation as an NT4 client. It is built for AI agents (and people) who debug robot code while it runs. All output can be piped straight into `jq`. For logs on disk, see [wpilog2json](https://github.com/tervay/wpilog2json).

## Install

On macOS or Linux:

```sh
curl -fsSL https://raw.githubusercontent.com/tervay/nt2json/main/install.sh | sh
```

On Windows, in PowerShell:

```powershell
irm https://raw.githubusercontent.com/tervay/nt2json/main/install.ps1 | iex
```

The script downloads the latest release to `~/.local/bin/nt2json` (on Windows, `%LOCALAPPDATA%\Programs\nt2json\nt2json.exe`) and adds that folder to your PATH. Open a new terminal afterwards.

To update, run `nt2json update`. It downloads the latest release for your OS and replaces the executable in place, keeping its name and folder. A copy from `cargo install` is replaced with the release binary too.

You can also download the binary for your OS from the [Releases](../../releases) page. It is a single file with nothing else to install. On macOS, a binary downloaded in a browser may be blocked the first time it runs. To unblock it, run `xattr -d com.apple.quarantine nt2json-macos-*`.

Or build it from source with [Rust](https://rustup.rs/):

```sh
cargo install --git https://github.com/tervay/nt2json
```

The examples below use [jq](https://jqlang.org/). On Windows, install it with `winget install jqlang.jq`, then open a new terminal.

## Usage

```sh
nt2json info [-e GLOB ...] [-x GLOB ...]
nt2json read [-e GLOB ...] [-x GLOB ...] [--duration SEC] [--every SEC] [--limit N]
nt2json snapshot [-e GLOB ...] [-x GLOB ...]
nt2json set TOPIC VALUE [--type TYPE]
nt2json update
nt2json --version
```

Every command except `update` connects to `localhost:5810`, which is where a robot simulation listens. Use `--team N` to connect to a robot at `10.TE.AM.2`, `--host HOST` for any other address, and `--port PORT` for another port.

`info`, `read` and `snapshot` take `-e` and `-x`. `-e` takes a glob (`*`, `?`, `[...]`) that is matched against the full topic name. `-x` skips the topics that match its glob. You can repeat both. Without `-e`, the tool uses every topic. Server meta topics such as `$clients` are only included when a `-e` glob starts with `$`.

`info` prints one JSON object that lists every topic on the server:

```json
{"server":"localhost:5810","topics":[
  {"name":"/AdvantageKit/Drive/Gyro/AccelerationX","type":"double","properties":{"unit":"Meter per Second per Second"}}]}
```

`snapshot` prints each topic's current value, sorted by name. `t` is the time the value was set, in seconds on the server's clock: on a robot this is FPGA time, which is the same clock as in its `.wpilog` files. Topics that have no value are left out.

```json
{"t":742.897084,"name":"/AdvantageKit/RealOutputs/Odometry/Position","value":{"translation":{"x":5.8,"y":2.6},"rotation":{"value":0.61}}}
```

`read` prints the current values first, then every change as it happens, in the same format. It runs until you stop it with Ctrl-C, or until:

- `--duration`: SEC seconds have passed.
- `--limit`: N values have been printed.

`--every` thins out fast topics: for each topic, it skips values that come less than SEC after the last value it printed.

`set` publishes one value to a topic and prints it in the same format. VALUE is JSON (`1.5`, `true`, `[1, 2]`, `{"a": 1}`). Text that isn't valid JSON is sent as a string, so `nt2json set /SmartDashboard/Auto left` works without extra quotes. An existing topic keeps its type, and a value that doesn't fit that type is an error. A new topic gets `--type`, or a type inferred from VALUE: `boolean`, `double`, `string`, `json`, or an array of one of those. New topics are created as retained, so they stay on the server after `nt2json` disconnects.

### Examples

```sh
nt2json info | jq -r '.topics[] | "\(.name)\t\(.type)"'
nt2json snapshot -e '/SmartDashboard/*'
nt2json snapshot --team 1234 -e '/AdvantageKit/RealOutputs/*' -x '*/Alerts/*'
nt2json read -e '/AdvantageKit/RealOutputs/Odometry/Position' --duration 5 | jq -c '[.t, .value.translation.x, .value.translation.y]'
nt2json read -e '/AdvantageKit/DriverStation/*' --every 0.5
nt2json set /SmartDashboard/Speed -1.5
nt2json set /Tuning/Arm/kP 0.2 --type double
```

### How values are printed

| Topic type | JSON value |
|---|---|
| `boolean`, `int`, `float`, `double`, `string` | the JSON scalar |
| `boolean[]`, `int[]`, `float[]`, `double[]`, `string[]` | an array |
| `json` | the parsed JSON |
| `msgpack` | the decoded MessagePack |
| `struct:X`, `struct:X[]` | an object (or an array of objects), decoded with the schemas the server publishes under `.schema/struct:X`, including nested structs, enums and bit-fields |
| anything else (`raw`, `proto:*`, ...) | a hex string |

Values that JSON can't represent (NaN and ±Infinity) are printed as `null`. Errors go to stderr, so stdout always holds valid JSON.

nt2json speaks NetworkTables 4 only. NetworkTables 3 servers (from before 2023) are not supported.

## Development

```sh
cargo test
cargo build --release
```

The binary is `target/release/nt2json`. Push a tag such as `v0.1.0` to build binaries for Linux (x86_64 and arm64), Windows, and macOS (arm64 and x86_64) and attach them to a GitHub release.

## License

[MIT](LICENSE)
