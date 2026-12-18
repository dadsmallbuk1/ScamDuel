# The ScamDuel phone hook for VIctory Bogdy

`scamduel-phone-hook-bogdy.patch` applies to VIctory Bogdy **v2.5.0** (commit `816de3f`) with `git apply`. It changes six files and
adds two. Like VIctory Bogdy, it is licensed under the GPL-3.0 (see `LICENSE` here).

| File | What it does |
|---|---|
| `crates/bogdy-gpu/src/phone_app.rs` (new) | Finds the phone's screen texture each frame and tells the mod which home-screen icon is selected. It blends the mod's icon onto the home screen, hides the game's own selection ring when the mod's icon has focus, and shows the mod's app full screen while it's open. The mod talks to it through shared memory (`Local\PA_PHONE_APP_1`). Without the mod, the hook only checks for that memory once a second. |
| `crates/bogdy-gpu/src/draw.rs`, `list.rs`, `lib.rs`, `barriers.rs` | Run the hook when the game finishes drawing the phone's screen. |
| `crates/bogdy-hle/src/modules/gameinput.rs` | Holds back from the game the controller buttons the app uses while it's open, so pressing B in the app doesn't also close the phone. This only happens while the mod is running. |
| `apps/bogdy/src/testdll.rs` (new), `apps/bogdy/src/main.rs` | An optional DLL loader: `PA_TEST_DLL=<path>` loads that DLL once `<path>.go` appears. |

The screen-finding method and the selection-ring detection are adapted from Pocket-iOS by FaZeBuns
(https://github.com/FaZeBuns/Pocket-iOS-GTA6, GPL-3.0-or-later), credited in `phone_app.rs`.

This is a port of `larpcity-patch/`. VIctory Bogdy redraws the game's GPU state lazily, so after the hook draws on the
phone's screen it marks that state to be set again before the game's next draw (as Bogdy already does after DLSS
records into a list), instead of setting it at once as the LarpCity version does.
