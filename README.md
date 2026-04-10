# Snip Launcher

A Rust based Minecraft launcher with AFK/headless workflow support.

## Goals

- Manage many instances in a spreadsheet-style table UI.
- Assign accounts to instances.
- Support headless launch workflows.
- Support proxy configuration per launch.
- Launch many assigned instances in parallel.
- Creating and managing botting instances similarly to an AFK client

## Getting started

```bash
cargo run
```

This opens the desktop GUI by default.
By default, config is stored at `~/.local/share/sniplauncher/snip-launcher-config.json`.

## CLI usage

```bash
cargo run -- --config ./snip-launcher-config.json instances
cargo run -- --config ./snip-launcher-config.json grid
cargo run -- --config ./snip-launcher-config.json accounts
cargo run -- --config ./snip-launcher-config.json proxies
cargo run -- --config ./snip-launcher-config.json login
cargo run -- --config ./snip-launcher-config.json create-instance --name "1.21.1 Vanilla" --version 1.21.1
cargo run -- --config ./snip-launcher-config.json assign --instance-id <INSTANCE_ID> --account-id <ACCOUNT_ID>
cargo run -- --config ./snip-launcher-config.json assign --instance-id <INSTANCE_ID> --proxy-id <PROXY_ID>
cargo run -- --config ./snip-launcher-config.json launch --instance-id <INSTANCE_ID>
cargo run -- --config ./snip-launcher-config.json launch --all-assigned --max-concurrency 8
```

## Current capabilities

- Spreadsheet-style assignment grid (`grid`) that shows instance metadata with resolved account/proxy links.
- Desktop layout with instance sidebar, central spreadsheet table, and details panel.
- Per-instance account and proxy assignment from GUI and CLI (`assign`) with clear flags.
- Microsoft device-code login flow (`login`) with launcher/profile token capture.
- Prism-compatible vanilla instance scaffold creation (`create-instance`) with `instance.cfg` + `mmc-pack.json`.
- Native Minecraft preparation before launch (version metadata, libraries, assets, natives).
- Real process spawning for each launch based on per-instance launch command config.
- Concurrent batch launch execution for all assigned instances (`launch --all-assigned ...`).
- Headless defaults with per-launch overrides.
- Proxy endpoint injection into process environment (`HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`).

## Launch command config

Each instance stores:

- `launch_program` (default: `java`)
- `launch_args` (default: `["-Xmx2G","-jar","client.jar"]`)

The launcher executes:

`launch_program + launch_args + extra_args` in the instance `path`.

To run a real Minecraft instance, set these fields to your actual launch executable and args.
