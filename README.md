# Tilescape

**A tiling window manager for macOS with Hyprland-style animations.** Written in Rust without a single dependency, it answers a key press in about 20 ms and uses no CPU between presses. It reads an existing [AeroSpace](https://github.com/nikitabobko/AeroSpace) config, so your keys work from the first minute.

![Windows open, glide, resize and slide between workspaces](docs/demo.webp)

## Install

```sh
brew tap matthewgson/tap
brew trust matthewgson/tap           # if your Homebrew has this command: it loads no other people's formulae without it
brew install matthewgson/tap/tilescape
brew services start tilescape        # now, and at every login
tilescape permissions                # shows where to allow it, and waits until you have
```

Tilescape uses two permissions, under System Settings > Privacy & Security:

- **System & App Protection Override** is required: it is how windows are moved. That is its name on macOS 27; before, it was **Accessibility**. (macOS 27 still has a page called Accessibility, but only for screen readers and the like.) Tilescape starts by itself once you allow it.
- **Screen & System Audio Recording** is optional and makes the animations smooth. Without it, windows move in steps and workspaces switch at once. Pictures stay in memory and are never saved. macOS may quit Tilescape when you allow this; it comes back within about ten seconds. If not, run `brew services restart tilescape`.

macOS does not always ask, nor put Tilescape in the list. Then drag it there from the Finder window that `tilescape permissions` opens, or click **+**.

`tilescape quit` stops it and brings every window back on screen. After an update, run `brew services restart tilescape`: until then the old version goes on, without its smooth animations. To remove it: `brew services stop tilescape && brew uninstall tilescape`.

This is a first release, tested only on macOS 26 with Apple silicon. It should run on macOS 15 or later; please report what you find. SIP stays on.

**From source:** `scripts/bundle.sh --install` puts the app in `~/Applications`. It needs Rust and the Xcode command line tools, nothing else.

## Keys

The defaults are AeroSpace's:

| Keys | |
|---|---|
| `⌥ H J K L` | Focus left, down, up, right |
| `⌥⇧ H J K L` | Move the window |
| `⌥ 1`…`9`, `⌥⇧ 1`…`9` | Go to a workspace, send the window there |
| `⌥ Tab`, `⌥⇧ Tab` | Previous workspace, workspace to the next monitor |
| `⌥ /`, `⌥ ,` | Tiles, accordion; again to turn rows into columns |
| `⌥ -`, `⌥ =` | Shrink, grow |
| `⌥⇧ ;` then `F`, `R`, `⌫`, `Esc` | Float the window, reset the layout, close all others, reload the settings |

Windows can also be dragged and resized with the mouse.

## Coming from AeroSpace

Quit AeroSpace and start Tilescape. It reads `~/.aerospace.toml` (or `~/.config/aerospace/aerospace.toml`) as it is, and it also answers the `aerospace` command, so status bars and scripts keep working. Turn off `start-at-login` in AeroSpace, because only one of the two can run.

What is different: animations and borders, a layout that survives restarts and crashes, an optional dwindle layout, and one frozen app never holds up the others.

## Settings

Tilescape uses the first of these that exists: `~/.config/tilescape/tilescape.toml`, `~/.aerospace.toml`, `~/.config/aerospace/aerospace.toml`. Without any, it uses [`config/tilescape.toml`](config/tilescape.toml), which describes every option. To make your own:

```sh
mkdir -p ~/.config/tilescape
cp "$(brew --prefix)/share/tilescape/tilescape.toml" ~/.config/tilescape/
```

The format is [AeroSpace's](https://nikitabobko.github.io/AeroSpace/guide) plus the tables `[animations]`, `[border]` and `[tilescape]`. AeroSpace rejects those, so keep them out of a file that both should read. `tilescape check-config` finds mistakes and `tilescape reload-config` applies changes.

With several monitors, workspaces live on the main one, except those that you pin (`workspace-to-monitor-force-assignment`) or move to another. When a monitor goes away, its workspaces wait on the main one until it is back.

## Animations

Modeled on Hyprland's. Names, styles, curves and spring values are the same; only the syntax is TOML.

| Setting | What it does |
|---|---|
| `windows` | Moving and resizing. A spring by default, so changing direction midway looks natural. |
| `open`, `close` | `popin 87%`, `slide` or `gnomed`. A new window that you can already see does not enter this way: it glides to its tile from where its app put it, like any move. |
| `fade` | How fast windows that open or close appear and vanish |
| `workspaces` | `slidekeys` follows the keyboard (see below). Hyprland's own: `slide`, `slidevert`, `fade`, `slidefade 20%`, `slidefadevert 20%`; also `slidefadekeys 20%`. |
| `border`, `borderangle` | Border colors fade to the focused window and the gradient turns, `once` or in a `loop` |
| `dim` (in `[border]`) | Darkens windows without the focus |

Workspaces lie next to each other the way their keys do, and the view goes in a straight line from one to the other: down from 1 to Q, right from Q to R, diagonally from Q to S. It is always one screen, however far apart the keys are. A workspace's key is the one you bound to `workspace NAME`, or else the one it is named after. Without either, later workspaces are on the right, as with `slide`.

Springs are `'spring'` (default), `'easy'` (Hyprland's default) or your own `{ stiffness = 600, damping = 39 }`. Three looks to start from; take one:

```toml
# Hyprland's own defaults
[animations]
windows = { curve = 'easy' }
open = { curve = 'easy', style = 'popin 87%' }
workspaces = { ms = 194, curve = 'almostLinear', style = 'fade' }
```

```toml
# Calm: short distances and fades
[animations]
workspaces = { curve = 'spring', style = 'slidefadekeys 15%' }
borderangle = { style = 'off' }
```

```toml
# Playful: more bounce
[animations]
windows = { curve = { stiffness = 420, damping = 24 } }
workspaces = { curve = { stiffness = 420, damping = 28 } }
```

`close` shows only for windows closed with Tilescape's `close` command. After Cmd-W the window is gone before anyone can photograph it, so its border shrinks away and the neighbors move in.

## Commands

`tilescape help` lists them. They have AeroSpace's names, options and output formats.

### For status bars

`subscribe EVENT...` on AeroSpace's socket reports changes as they happen, so a bar never has to ask. It knows AeroSpace's `focused-workspace-changed`, `focus-changed`, `focused-monitor-changed` and `mode-changed`, the options `--all` and `--no-send-initial`, and one event of its own with everything a bar shows:

```json
{"_event":"workspaces-changed","mode":"main","focused":"Q","workspaces":[{"workspace":"Q","monitor":3,"visible":true,"occupied":true}]}
```

`monitor` is the CGDirectDisplayID. Each event is complete: a bar that reads slowly gets only the newest, and one that reads nothing for 5 seconds is disconnected. Events go out just before the windows start to move.

## How it works

- Tilescape keeps its own model of workspaces and windows. A key press changes the model and acts at once; what macOS reports is compared with it afterward.
- Each app gets one thread for its Accessibility calls, so a frozen app delays only itself.
- macOS does not let one app move another's windows smoothly. For an animation, Tilescape covers the monitor with pictures of the windows, moves the real windows once underneath, and lets Core Animation glide the pictures on the GPU.
- Tilescape does no work per frame. It describes each movement once and the window server plays it. Movements that overlap add up, which is how springs keep their speed.
- One picture serves a whole workspace. The wallpaper is in it, so translucent, blurred windows look right while they move.

Measured on an M2 Max with 3 to 5 translucent test windows on the built-in display:

| | |
|---|---|
| A workspace slide starts after | 20 ms (median of 93 under stress; 62 ms at worst) |
| Tilescape's own CPU | 0% idle, about 1% while switching workspaces twice a second |
| Memory | 12 MB |
| WindowServer's CPU while switching twice a second | 47% of one core, against 19% without animation |
| Extra WindowServer CPU for `borderangle` in a `loop` | 8 points, all the time. The default, `once`, costs nothing at rest. |

## Limits

- Videos pause during an animation, and dialogs that Tilescape does not manage are hidden for its duration.
- The focused window's border is drawn over a floating window that crosses it.
- Without Screen Recording, borders run slightly apart from the windows while these move.
- It uses private macOS functions for pictures and focus. `cargo test` tells if a macOS update removed one.
- Tilescape has its own workspaces and does not manage native Spaces. Use one Space per display.
- After a crash, windows on hidden workspaces are parked in a screen corner; starting Tilescape again restores the layout.

## Development

`cargo test` checks the logic. `scripts/sandbox.sh start 3` runs Tilescape on three throwaway windows, without touching yours and next to another window manager. `scripts/demo.sh` records the picture above.

## Thanks

To [AeroSpace](https://github.com/nikitabobko/AeroSpace) for the workspace model, the commands and the config format, and to [Hyprland](https://hypr.land) for showing how windows should move. Tilescape is an independent project and shares no code with either.

MIT license.
