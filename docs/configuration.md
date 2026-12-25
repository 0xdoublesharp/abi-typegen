# Configuration

Run abi-typegen from the contract project's root. Compile contracts first; the
CLI reads artifacts rather than compiling Solidity. See [Forge integration](forge-integration.md)
for build and watch workflows.

## Foundry configuration

The CLI reads `foundry.toml` in the working directory. Use
`--config path/to/foundry.toml` to select another TOML file. Paths in the file remain
relative to the working directory. Without `--config`, a missing `foundry.toml`
uses defaults. An explicitly selected file must exist unless you are running
`init`.

```toml
[profile.default]
out = "out"

[abi-typegen]
out = "src/generated"
target = ["viem", "python"]
wrappers = true
contracts = []
exclude = ["*Test", "*Mock"]
```

`[profile.default].out` is the compiled artifact directory.
`[abi-typegen].out` is the generated binding directory. The parser reads the
`default` Foundry profile; use `--artifacts` when building into a different path.
`abi-typegen init` adds an `[abi-typegen]` scaffold to `foundry.toml`. If
the file is a symlink, `init` updates the shared target and preserves the link.

| Setting     | Default           | Meaning                                                           |
| ----------- | ----------------- | ----------------------------------------------------------------- |
| `out`       | `"src/generated"` | Generated output directory; created as needed                     |
| `target`    | `"viem"`          | One target, a comma-separated string, or an array of target names |
| `wrappers`  | `true`            | Emit callable wrappers for supported targets                      |
| `contracts` | `[]`              | Exact contract names to include; empty selects all                |
| `exclude`   | `[]`              | Contract-name patterns to exclude; `*` matches any sequence       |
| `package`   | `"contracts"`     | Go package, Kotlin/Java package, PHP namespace, or Unreal module identifier |

Targets are `viem`, `zod`, `wagmi`, `ethers`, `ethers5`, `web3js`, `python`, `go`,
`rust`, `swift`, `csharp`, `fsharp`, `ocaml`, `q`, `kotlin`, `java`, `dart`, `php`, `cobol`, `ruby`, `shell`, `elixir`, `godot`, `unreal`, `c`, `cpp`, `solidity`, and `yaml`.
Aliases are `ethers6` for `ethers`, `web3` for `web3js`, `cs` for `csharp`, `kt` for
`kotlin`, `fs` or `f#` for `fsharp`, `ml` for `ocaml`, `kdb` or `kdb+` for `q`,
`c++` for `cpp`, `sol` for `solidity`, and `yml` for `yaml`.

These target settings are equivalent:

```toml
target = "viem,python"
```

```toml
target = ["viem", "python"]
```

A single distinct target writes directly under `out`. Aliases and repeated names
count once. Multiple targets write under named
subdirectories such as `src/generated/viem/` and `src/generated/python/`.
Use explicit target lists; `all` and `all-ts` are not supported.

Setting `wrappers = false` suppresses wrappers for `viem`, `wagmi`, `ethers`,
`ethers5`, and `web3js` while retaining their ABI modules. For Rust it removes
alloy's `rpc` contract instance and keeps the types, ABI, and selectors. For Go,
Python, Swift, Kotlin, C#, Java, Dart, PHP, Ruby, shell, Elixir, C, and C++ it omits callable wrappers while keeping
primary ABI metadata and value types. F# and OCaml retain ABI metadata and records;
q retains ABI metadata and event table schemas while omitting decoding and row helpers.
Godot and Unreal retain their metadata
classes while omitting callable codec/client wrappers. It does not suppress Zod
schemas, Solidity interfaces, or other output. See
[generated output](generated-output.md) for filenames.

`package` sets the Go package name (a lowercase identifier that is not a keyword),
the Kotlin/Java package (dot-separated identifiers), the PHP namespace
(backslash-separated identifiers), or the Unreal module identifier used to form
its C++ export macro. The default is `contracts`. abi-typegen rejects values
that are invalid for any selected target. Other targets ignore it.

## CLI overrides

The `generate` and `diff` commands accept artifact, output, target, and selection
overrides. Use the command's `--help` for its complete flag set.

```sh
abi-typegen generate \
  --artifacts ./out \
  --out ./types \
  --target viem,python \
  --contracts Token,Vault \
  --exclude "*Test,*Mock" \
  --clean
```

| Flag                   | Meaning                                                                    |
| ---------------------- | -------------------------------------------------------------------------- |
| `--artifacts <path>`   | Compiled artifact directory                                                |
| `--out <path>`         | Generated output directory                                                 |
| `--target <names>`     | One target or a comma-separated list                                       |
| `--contracts <names>`  | Contract allowlist, repeated or comma-separated                            |
| `--exclude <patterns>` | Comma-separated contract-name patterns; quote shell wildcards              |
| `--no-wrappers`        | Suppress wrappers (and Rust's `rpc` instance) while keeping primary output |
| `--package <name>`     | On `generate` and `diff`, the Go/Kotlin/Java package, PHP namespace, or Unreal module identifier |
| `--clean`              | On `generate`, remove stale generated files                                |
| `--check`              | On `generate`, compare output without writing; exit nonzero if stale       |
| `--config <path>`      | Select a Foundry-style TOML configuration file                             |
| `--hardhat`            | Use the Hardhat artifact layout and defaults                               |

Generation validates the selected artifacts and renders the output before writing
or cleaning. Invalid artifacts and duplicate output names fail without modifying
existing generated files. Output filenames must be unique even when compared
without regard to case, so projects work on both case-sensitive and
case-insensitive filesystems. Generation corrects case-only renames and leaves
unchanged files in place.

Use separate commands for updating files and checking them:

```sh
abi-typegen generate --clean
abi-typegen generate --check
abi-typegen diff
```

`--check` does not write or clean output, even if `--clean` is also passed.
`diff` reports changes without writing. Both checks and cleanup recognize stale
bindings by filename and generated header in the output directory and its
target subdirectories. Switching between single and multiple targets also
checks the old layout. Cleanup leaves unrelated files and nonempty directories
in place. Use a dedicated output directory because generation replaces files
at the exact paths it produces.

An allowlist entry that matches no artifact fails generation and checks unless
excluded. Artifact filenames must use Solidity contract identifiers. Discovery
accepts a symlink for the artifact root and skips links inside it.

Foundry adds the compiler version, compiler profile, or both to a filename when
it compiles a contract more than once. Select `IERC20.0.8.19.json` or
`IERC20.via-ir.json` as `IERC20`. A sibling `IERC20.json` takes precedence. If
several variants exist without a plain file, generation warns and skips that
contract. An explicit selection or `--clean` stops until you resolve the
ambiguity. For example, pass `--exclude IERC20.0.8.19` to omit that version.
Files from Foundry's `extra_output_files` setting, such as `IERC20.abi.json` and
`IERC20.metadata.json`, are ignored.

## Inspecting compiled contracts

Use `json` to inspect the selected contracts or pipe their ABIs into another
tool. The same `--artifacts`, `--contracts`, and `--exclude` options apply.

```sh
abi-typegen json --artifacts ./out --contracts Token,Vault --pretty
```

Each entry in the JSON array includes the contract name, the ABI without
[unsupported items](generated-output.md#unsupported-abi-items), counts of functions, events, and errors, and flags for the constructor,
fallback, and receive functions. If any selected artifact fails to parse,
the command exits with an error and leaves standard output empty.

On multicore systems, generation, checks, diffs, and JSON export can read two
artifacts at a time when you select at least eight contracts. Results and
errors still follow contract name order. To reduce work on a large project,
use `--contracts` to select just the contracts you need.

## Hardhat plugin

Add the plugin to an existing Hardhat project. Hardhat 3 uses the plugin-object
form:

```typescript
import { defineConfig } from "hardhat/config";
import abiTypegen from "@0xdoublesharp/hardhat-abi-typegen";

export default defineConfig({
  plugins: [abiTypegen],
  typegen: {
    out: "src/generated",
    target: ["viem", "python"],
    wrappers: true,
    contracts: [],
    exclude: ["*Test", "*Mock"],
    package: "contracts",
  },
});
```

Retain your project's compiler, network, and other settings alongside `typegen`.
`package` is optional and passes `--package` to the CLI for Go, Kotlin, Java,
PHP, and Unreal targets. `target` must be a non-empty target string or a
non-empty array of target strings. For Hardhat 2, import the plugin for its
registration side effect and add the same `typegen` options to the exported
configuration:

```typescript
import "@0xdoublesharp/hardhat-abi-typegen/hardhat2";
```

The plugin invokes generation after compilation from the Hardhat project root
and passes its configuration to the CLI. A direct `abi-typegen --hardhat`
invocation does **not** execute or read `hardhat.config.ts`; it selects
`artifacts/contracts` as the default artifact path. Combine `--hardhat` with
`--config` to read target and output settings from a separate TOML file, or pass
the flags directly. The `init` command is for Foundry projects only.

```sh
abi-typegen generate --hardhat --target viem --out src/generated
```

## Importing an ABI

`fetch` accepts an explorer address or a local JSON file. It saves a validated
artifact and generates bindings for the imported contract and the other selected
artifacts. This keeps shared exports such as `index.ts` and `mod.rs` current
across successive imports. The explicit import is included for that run. Update
any allowlist or exclusions to include it in future runs.

Use `--contracts` or `--exclude` to narrow the other bindings included in the
shared exports. For example, `--contracts Token` imports just `Token`. An
invalid or duplicate unrelated artifact produces a warning and is skipped.
An invalid import or a collision with the imported contract stops the command
before it replaces the saved artifact.

```sh
abi-typegen fetch --name Token --network mainnet 0x0000000000000000000000000000000000000001
abi-typegen fetch --name Token --file ./Token.abi.json
```

The address above is a syntax example; replace it with a verified contract address.
Local input can be a raw ABI array or an artifact object containing an `abi` field.

| Flag                 | Meaning                                                  |
| -------------------- | -------------------------------------------------------- |
| `--name <name>`      | Required contract name for artifact and generated files  |
| `--file <path>`      | Local ABI input; mutually exclusive with an address      |
| `--network <name>`   | Built-in explorer shortcut; defaults to `mainnet`        |
| `--url <url>`        | Etherscan-compatible API endpoint; overrides `--network` |
| `--api-key <key>`    | Explorer API key; also read from `ETHERSCAN_API_KEY`     |
| `--artifacts <path>` | Where to save the artifact                               |
| `--contracts <names>` | Select other bindings by name, repeated or comma-separated |
| `--exclude <globs>`   | Skip other contracts that match comma-separated patterns |
| `--force`            | Permit replacing an existing artifact                    |

Set target/output options in `[abi-typegen]` for `fetch`; it has no `--target` or
`--out` flags. You can select that TOML file with the global `--config` option:

```sh
abi-typegen --config ./foundry.toml fetch --name Token --file ./Token.abi.json
```

The CLI loads `.env` before parsing arguments. Keep API keys out of committed
configuration and shell examples:

```dotenv
ETHERSCAN_API_KEY=your_key_here
```

Network aliases and URLs are compiled into the CLI in [src/fetch.rs](../src/fetch.rs).
Examples include `mainnet`, `sepolia`, `base`, `arbitrum`, and `polygon`. They are
not discovered from a live chain list, and an alias does not guarantee explorer
availability. Use `--url` for a compatible endpoint not covered by your installed
version.

For COBOL output, `--no-wrappers` retains signature metadata comments
and omits callable subprograms. Its C bridge retains the ABI constant without runtime helpers.
