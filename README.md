# ScamDuel

**An online casino on your character's phone.** ScamDuel adds a casino app to the in-game phone of the title that
[LarpCity](https://github.com/larpcity/larp), VIctory Bogdy and
[VODKA](https://github.com/skuza-oss/vodka) run. It has five games: Slots, Plinko, Rocket, Mines and Roulette. You bet
your character's real in-game cash, and every win is paid into the game's own wallet. It's in the game's
sense of humour, and every game has fair, published odds.

![ScamDuel open on the phone in game](docs/screenshots/ingame_app.png)

> **This repository contains no game files, code or assets.** You need your own copy of the game and of LarpCity.
> ScamDuel is a fan-made, single-player mod. It is not affiliated with or endorsed by the game's developer or
> publisher, or by the LarpCity, VIctory Bogdy or VODKA projects. Only in-game money is ever bet: there is no real money and nothing online.

## The games

![The five games](docs/screenshots/games.png)

| Game | How it plays | Pays back on average |
|---|---|---|
| **Slots** | Three reels, one pay line, three of a kind pays up to 50x | ~91% |
| **Plinko** | Drop balls through 12 rows of pegs; Low, Medium and High risk tables (High pays up to 170x) | ~99% |
| **Rocket** | The multiplier climbs until the rocket blows up. Cash out before it does | 99% |
| **Mines** | A 5x5 board with 1, 3, 5, 8, 12 or 24 hidden mines. Turn tiles for gems and cash out whenever you like | 99% |
| **Roulette** | Single-zero wheel: numbers, colours, odd/even, halves, dozens and columns | 97.3% |

Bets run from $10 to $1,000. Nothing is rigged: every result comes from a fair random draw, and the odds above
are checked by unit tests. You'll
still lose over time, just slowly.

## It lives on the phone

![The ScamDuel icon on the phone's home screen](docs/screenshots/ingame_icon.png)

- The ScamDuel icon sits in the empty space after the phone's own apps. Move right from the last app to select it,
  then press **A** to open it.
- It's controlled the same way as the phone, with a controller or keyboard. The controls for each screen are shown at
  the bottom of the app.
- It has its own artwork and sounds, all made from scratch for this mod (see `mod/art/`), plus cash-out sounds,
  pegs, a ball rolling around the wheel and a rocket engine.

## House rules (the cash cap)

The game caps the cash you can carry at $20,000. ScamDuel works within that cap, the way a real casino app would:

- **Max win per bet.** Every bet shows the most it can pay (**MAX WIN**): the room left in your pocket. Rocket and
  Mines cash out by themselves when a bet reaches it. Nothing you win is ever silently lost.
- **Daily win limit.** ScamDuel pays out at most $25,000 of profit per in-game day, and the lobby shows what's left.
  The limit resets at in-game midnight.

![A max-win cash-out and the daily limit](docs/screenshots/limits.png)

## Install

1. Download **ScamDuel-v1.0.0-win64.zip** from the [latest release](https://github.com/dadsmallbuk1/ScamDuel/releases/latest)
   and unzip it.
2. Close the game. Run **ScamDuel-Setup.exe**, drag your LarpCity 1.3.1, VIctory Bogdy 2.5.0 or VODKA 0.7.6 install
   folder onto its window, press Enter and pick **1 (Install)**.
3. Start the game as usual. ScamDuel is on the phone's home screen.

To remove it, run ScamDuel-Setup.exe again and pick **2 (Uninstall)**.

The installer only touches your install's `bin` folder: it keeps your runtime exe as `<name>.before-scamduel`, puts the
same release with the ScamDuel phone hook in its place, and copies `ScamDuel.dll` into `bin\mods`, which the runtime
loads by itself. Uninstalling puts your exe back and deletes the DLL. Every file is checked against its SHA-256 before
it is copied. The installer's source is in [`installer/`](installer/), and every binary in the zip is built from the
source in this repository and the runtimes' release tags (see [Building](#building)). VirusTotal results for each file
are in [`docs/virustotal.md`](docs/virustotal.md).

Windows SmartScreen may warn that the installer is from an unknown publisher: it isn't code-signed. Choose
**More info → Run anyway**, or build it yourself.

## What you need (to build it yourself)

1. A runtime with the ScamDuel phone hook, which lets a mod draw its own app on the game's phone. Without it,
   ScamDuel has nowhere to show up. Pick the one you play on:
   - **LarpCity v1.3.1** with the patch in [`larpcity-patch/`](larpcity-patch/), or
   - **VIctory Bogdy v2.5.0** with the patch in [`bogdy-patch/`](bogdy-patch/), or
   - **VODKA v0.7.6** with the patch in [`vodka-patch/`](vodka-patch/).
2. **The ScamDuel DLL**, built from [`mod/`](mod/).

The release zip has both ready-made (see [Install](#install)); this is how to build them yourself.

## Building

You need the Rust toolchain (stable, 1.88 or newer) on Windows.

**1a. The patched LarpCity runtime** (if you play on LarpCity)

```powershell
git clone https://github.com/larpcity/larp
cd larp
git checkout v1.3.1
git apply path\to\ScamDuel\larpcity-patch\scamduel-phone-hook.patch
cargo build --release -p larp
```

Back up the `bin\larp.exe` of your LarpCity v1.3.1 install, then replace it with `target\release\larp.exe`.
See [`larpcity-patch/README.md`](larpcity-patch/README.md) for what the patch changes.

**1b. The patched VIctory Bogdy runtime** (if you play on VIctory Bogdy)

```powershell
git clone <VIctory Bogdy's official repository> victory-bogdy
cd victory-bogdy
git checkout v2.5.0
git apply path\to\ScamDuel\bogdy-patch\scamduel-phone-hook-bogdy.patch
.\scripts\BUILD_AMD.ps1
```

Bogdy's own build script writes `victory-amd.exe` into `build\artifacts\<commit>-<time>\`. Back up the
`bin\victory-amd.exe` of your VIctory Bogdy v2.5.0 install, then replace it with the new one. Building Bogdy also
needs the DirectX shader compiler (`dxc`), which comes with the Windows SDK; set `DXC` to its path if the build can't
find it.

**1c. The patched VODKA runtime** (if you play on VODKA)

```powershell
git clone https://github.com/skuza-oss/vodka
cd vodka
git checkout v0.7.6
git apply path\to\ScamDuel\vodka-patch\scamduel-phone-hook-vodka.patch
$env:CARGO_PROFILE_RELEASE_LTO = 'fat'; $env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = '1'
cargo build --release --locked -p larp --target x86_64-pc-windows-msvc
```

VODKA's own `build-release.ps1` refuses a checkout with changes, so build with `cargo` as above (the same settings its
release uses). Back up the `bin\vodka.exe` of your VODKA v0.7.6 install, then replace it with
`target\x86_64-pc-windows-msvc\release\vodka.exe`. Like Bogdy, VODKA needs the DirectX shader compiler (`dxc`).

**2. The mod**

```powershell
cd path\to\ScamDuel\mod
cargo build --release
```

This builds `target\release\victory_trainer.dll`. The artwork and sounds are already in
`mod\victory-menu\assets\casino`. To regenerate them, run `python mod\art\make_casino_art.py` and
`python mod\art\make_casino_sounds.py` (needs Pillow and NumPy).

## Loading the mod

Put `victory_trainer.dll` in your install's `bin\mods` folder (named anything ending in `.dll`, for example
`ScamDuel.dll`): all three runtimes load every DLL there when they start, and ScamDuel waits for the game by itself.
This is what the installer does.

For testing, the patched runtime can also load the DLL later, once you're in the world:

1. Before starting the game, set `PA_TEST_DLL` to the full path of `victory_trainer.dll`.
2. Start the game and wait until you're in the world.
3. Create an empty file with the same path plus `.go` (for example `victory_trainer.dll.go`). The runtime loads the
   DLL and deletes the file.

Most of the development tests used this; the release tests used the installer and `bin\mods`. ScamDuel is built on CptnTrainer, so CptnTrainer's own DLL injector
should work too, but that hasn't been tested.

Because ScamDuel is built on CptnTrainer, the DLL also includes CptnTrainer's trainer menu.

## Status

- Tested in game on LarpCity v1.3.1 and on VIctory Bogdy v2.5.0, both with game build 1.0.2.1: all five games, real-cash bets and payouts, saving and
  reloading, and the cash limits. The tests set the player's own saves aside and restored them byte-for-byte after
  every run.
- VODKA v0.7.6: tested in game (all five games) with the release installer, which was tested the same way on
  LarpCity and VIctory Bogdy: install, play, uninstall, with the original runtime back byte-for-byte each time.
- Not tested: other versions of these runtimes, other game builds, and other forks. The game addresses ScamDuel uses are checked
  against build 1.0.2.1 before any call, and anything that doesn't match is left alone.

## Credits

ScamDuel is built on the work of these projects. Their licences require these credits, and they're gladly given.

- **CptnMath — CptnTrainer**, https://github.com/CptnMathh/CptnTrainer (AGPL-3.0 with attribution terms).
  ScamDuel is a fork of CptnTrainer. Its trainer framework, overlay, input, script-thread hook (`scriptthread.rs`)
  and the wallet methods behind the real-cash bets (`wallet.rs`) come from it.
- **VIctory Bogdy** by ByBogdy (GPL-3.0). The second runtime ScamDuel
  supports; `bogdy-patch/` is a port of the phone hook to it.
- **VODKA** by skuza-oss, https://github.com/skuza-oss/vodka (GPL-3.0-or-later). `vodka-patch/` is a port of the
  phone hook to it.
- **LarpCity**, https://github.com/larpcity/larp (GPL-3.0-or-later). ScamDuel runs on LarpCity, and the phone hook is a
  patch against it. LarpCity is in turn a modified version of **VIctory** (https://github.com/Marvisak/VIctory), which
  the trainer menu also comes from.
- **Pocket-iOS** by FaZeBuns, https://github.com/FaZeBuns/Pocket-iOS-GTA6 (GPL-3.0-or-later). The method for finding the
  phone's screen, telling when the home screen shows and spotting the selection ring is adapted from it
  (`phone_app.rs`).
- **Kerosene** by ACDevkit (MIT): the wallet and TLS-slot methods credited in `wallet.rs` and `scriptthread.rs`.
- **VISE** by letilav0 (MIT): native hashes for the camera and world calls.
- **worldsmith** by worldsmithh (GPL-3.0-or-later): the payment method and parts of the script hook.

All of ScamDuel's own artwork and sounds are drawn and synthesized by the scripts in `mod/art/`; there are no outside
assets.

## License

- The mod (`mod/`) is licensed under the **GNU Affero General Public License v3.0** with the additional attribution
  terms of CptnTrainer: see [`LICENSE`](LICENSE). Any copy or derivative must keep the credit
  "CptnMath — CptnTrainer" with its link, and must keep the attribution notices in the source files.
- The LarpCity patch (`larpcity-patch/`) is licensed under the **GNU General Public License v3.0 or later**, like
  LarpCity itself: see [`larpcity-patch/LICENSE`](larpcity-patch/LICENSE).
- The VODKA patch (`vodka-patch/`) is licensed under the **GNU General Public License v3.0 or later**, like VODKA
  itself: see [`vodka-patch/LICENSE`](vodka-patch/LICENSE).
- The VIctory Bogdy patch (`bogdy-patch/`) is licensed under the **GNU General Public License v3.0**, like VIctory
  Bogdy itself: see [`bogdy-patch/LICENSE`](bogdy-patch/LICENSE).

\*ScamDuel, its affiliates and assigns shall not be held liable for any losses, regrets or life choices. Void where
prohibited.
