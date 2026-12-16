# Aerozine

A fast launch card for Roblox on Windows. When a game starts, Aerozine shows the game, the server and each step of the join (Roblox up, finding a server, joining, joined) in a small native window, then reports how long the launch took.

The card is drawn with Direct2D, DirectWrite and DirectComposition. Its first frame is ready about 30 ms after it is asked for: it draws on the WARP software rasterizer first and moves to the GPU once the hardware device is ready.

Aerozine is experimental. Today it is a library that [RoALT](https://github.com/inspectsoftware/RoALT) builds in for every launch. A standalone `aerozine.exe` that handles Play links from the Roblox website is planned; its starting point is in `parked/standalone/` and is not built.

## Use it

```toml
[dependencies]
aerozine = { git = "https://github.com/inspectsoftware/Aerozine", tag = "v0.1.0" }
```

```rust
let card = aerozine::show(aerozine::Look::default(), aerozine::Brand::aerozine());
card.send(aerozine::model::LaunchEvent::Spawned { at_ms: aerozine::now_ms(), pid })?;
aerozine::follow(&follow, &card, || client_exited(), |found| { /* game or account found in the log */ });
```

The host passes its own `Brand` (name, vector mark, and what "Open" does), so the card carries the host's identity.

## Try the card

```powershell
cargo run --example card -- demo 2753915549
cargo run --example card -- demo 2753915549 --state light --state rtl --state error
cargo run --example card -- shot 2753915549 shots
```

`demo` plays a launch on screen and prints the first-frame time; `shot` writes still frames of every state.

## Layout

| Path | What |
| --- | --- |
| `crates/aerozine/src/card/` | The native card window (Windows) |
| `crates/aerozine/src/log.rs` | Reads launch facts from Roblox's client logs |
| `crates/aerozine/src/follow.rs` | Follows one launch's log and feeds the card |
| `crates/aerozine/src/game.rs` | Game details and images from Roblox's public APIs, cached |
| `crates/aerozine/src/region.rs` | Names the server's city from its DatacenterId, cached for a week |
| `crates/aerozine/locales/` | The card's strings in 18 languages |
| `brand/` | The Aerozine mark (Contact) as SVG, dark and light |
| `server/geo/` | `aerozine-geo`, the Worker that names a server's region |
| `parked/standalone/` | Not built: the start of the standalone link handler |

## What it sends

- Roblox's public APIs (`*.roblox.com`, images from `*.rbxcdn.com`) for the game's name, players, rating and pictures.
- `aerozine-geo.roalt-counterlive.workers.dev` for the region table, at most weekly. For a DatacenterId the table doesn't have, it sends that ID and the game server's /24, once per install. Never your own address, account or log.

Labels come from our own observation (route traces to each server range) in `server/geo/datacenters.json`; `npm run label` in `server/geo` lists the IDs seen in your logs.

## License

MIT. Geist is under the SIL Open Font License (`crates/aerozine/fonts/OFL.txt`).
