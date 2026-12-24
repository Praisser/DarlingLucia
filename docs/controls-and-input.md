# Controls, Mouse & Keyboard, DualSense & Trainer Guide

---

## 1. Mouse & Keyboard (`LARP_CONTROLS=auto|mnk|pad`)

Stock `larp` only supported keyboard-as-gamepad buttons with no mouse input. Our **Enhanced Fork (v2+)** adds Raw Input (`WM_INPUT`) mouse camera look, mouse triggers, scroll-wheel cycling, PC keyboard key-cap prompts, and customizable `controls.ini` keybinds.

### Capturing & Releasing the Mouse
- In `auto`, an active physical controller takes priority. Keyboard/mouse mapping returns after the last active pad has been idle for 300 ms, or immediately when it disconnects. `mnk` keeps the configured bindings available regardless of past controller input.
- While captured, a sampled short button/trigger press remains available to the next current pad reading for up to 100 ms. This does not change key bindings, extend mouse movement or generate repeated presses.
- **Capture mouse:** Wait for startup shader compilation to finish, then **left-click inside the game window** (when no controller is active, or anytime when `LARP_CONTROLS=mnk`). Returning via `Alt+Tab` or the taskbar re-captures automatically if the mouse was captured before focus loss; clicking the window title bar or frame leaves the cursor free.
- **Release mouse:** Press **`F10`** (and **`F1`** in Modern/Classic PC, opening the settings overlay), **`F6`** (release mouse hotkey), or **`Alt+Tab`** out of the window. All DarlingLucia hotkeys are rebindable in `F10 → Controls` (Hotkeys section).

### Default PC Keyboard & Mouse Bindings

| Action | Default Key / Mouse Button | Xbox Equivalent |
|---|---|---|
| **Move / Steer** | `W` `A` `S` `D` | Left Stick |
| **Camera Look / Aim** | **Mouse Movement** *(or `I` `J` `K` `L`)* | Right Stick |
| **Shoot / Accelerate (Gas)** | **Left Mouse Button** *(or `X`)* | Right Trigger (`RT`) |
| **Aim / Brake / Reverse** | **Right Mouse Button** *(or `Z`)* | Left Trigger (`LT`) |
| **Sprint** | `Left Shift` | `A` |
| **Confirm / Accept** | `Enter` | `A` |
| **Jump / Handbrake** | `Space` | `X` |
| **Reload / Cancel / Back** | `R` / `Backspace` | `B` |
| **Enter / Exit Vehicle** | `F` | `Y` |
| **Interact / Context** | `E` | D-Pad Right |
| **Weapon Wheel** | `Tab` / **Mouse Side Button 4** | Left Bumper (`LB`) |
| **Take Cover** | `Q` / **Mouse Side Button 5** | Right Bumper (`RB`) |
| **Cycle Weapons / D-Pad Left-Right** | **Mouse Scroll Wheel** | D-Pad Left / Right |
| **Crouch / Stealth** | `Left Ctrl` | Left Stick Click (`L3`) |
| **Look Behind** | `C` / **Middle Mouse Click** | Right Stick Click (`R3`) |
| **Phone / D-Pad** | `1` `2` `3` `4` *(or Arrow Keys)* | D-Pad Up / Down / Left / Right |
| **Camera Mode / View** | `V` | View / Select |
| **Pause / Map** | `Esc` / `P` / `M` | Menu / Start |
| **DarlingLucia Settings Menu** | **`F1`** / **`F10`** | — |
| **DarlingLucia Performance Overlay** | **`F3`** | — |
| **Full-Res Backbuffer Screenshot** | **`F12`** | — |
| **Borderless Window Toggle** | **`Alt + Enter`** | — |
| **MFG Unlocker Menu** (when it is installed) | **`End`** *(changed in that menu, or `ToggleKey` in `bin\MFG-Unlocker\RTX40MFG-UI.ini`)* | — |

- **Screenshots (`F12`):** Press `F12` at any time (with either KB+M or a controller active, with or without the `F1`/`F3`/`F10` overlays visible) to capture the full-resolution D3D12 swapchain backbuffer losslessly to `%LOCALAPPDATA%\victory\screenshots\darlinglucia-YYYYMMDD-HHMMSS.png` (override via `LARP_SCREENSHOT_DIR`).

### Controls Presets, Hierarchy, and the `F10 → Controls` Tab
`F1` / `F10` → **Controls** lets you search, filter, fold sections, and rebind every action with keyboard or mouse (click tabs/rows to focus, click toggles, double-click to rebind, right-click to go back, `Ctrl+F` to search, or **Find key** to inspect bindings by pressing any key). Section headings fold and unfold, and `Space` toggles all sections.

- **Controls presets (`profile = modern|enhanced|classic|custom`):**
  - **Modern PC (default):** Built-in stock layout above with every context-specific bind left unbound.
  - **Enhanced PC:** Full PC-first layout adding shared UI binds (`ui_*`), base fallbacks (`base_*`), menu/phone/map/arcade controls, weapon wheel toggle (`Tab`) and direct weapon slots (`1`–`5`, `` ` ``, `F1`, `F2`), Quick Options toggle (`Y`), Partner Menu toggle (`T`, with Partner Swap on `Tab`), Radio menu toggle (`LAlt`), WAiNK IT (`V`), Vitals HUD toggle (`H`), Focus (`CapsLock` / `Mouse4`), Crouch (`C`), Look Behind (`Mouse3`), scope/binocular scroll zoom (`WheelUp` / `WheelDown`), keyboard driving (`W`/`S` gas/brake, `E`/`LCtrl` lean, `LShift` horn, `Q` headlights, `B` cinematic), aircraft flight controls (`Shift`/`Ctrl` throttle, `W`/`S`/`A`/`D` pitch/roll, `Q`/`E` yaw, `Mouse1` fire, `Mouse2` free look, `G` gear), and `F10` for Settings so `F1` stays free for a weapon slot. The Performance Overlay is on `F3`, as in Modern PC, and on `F11`.
  - **Classic PC:** Traditional PC action-game layout mapped onto the title's Default pad scheme (`Shift` sprint, `Space` jump/handbrake, `Ctrl` crouch, `F`/`E` enter/interact, `Q` cover, `Tab` loadout, `C` look behind, `CapsLock` focus, `Mouse3`/`B` melee, `V`/`M` map, `T` phone, `G`/`Q`/`H` horn/radio/headlights, numpad/IJKL flight keys, and `Mouse4`/`Mouse5` stick drag).
  - **Custom:** Editing any binding switches to `Custom`. Your `Custom` layout is saved when you try another preset and restored if you switch back to `Custom`. DarlingLucia hotkeys stay unchanged when switching presets unless the preset explicitly sets them.
- **Inheritance & Base Fallbacks (`format = 3`):**
  - Shared **`ui_*`** bindings (`ui_select`, `ui_back`, `ui_x`, `ui_y`, `ui_prev`, `ui_next`, `ui_up`, `ui_down`, `ui_left`, `ui_right`) are inherited automatically by Menus, Phone, Map, Weapon Wheel, Radio Menu, Quick Options, Partner Menu, Prompts, and Arcade unless overridden per section. Pressing `ui_back` (`Mouse2`, `Esc`, or `Backspace` in Enhanced PC) also cleanly dismisses toggled Quick Options, Partner Menu, and toggled Cinematic Camera.
  - **`base_*`** bindings act as a safety net whenever an on-screen prompt shows a controller button that no active context or gameplay bind claims. Controls with an active fallback display it directly; clearing a control that has no fallback shows `None` (or `Off here` when explicit `none` blocks inheritance).
  - **Conflict detection** highlights keys used twice in the same situation while allowing safe reuse across separate situations (such as on foot vs. driving, menus, or wheels).
- **Weapon Wheel & Direct Slot Hotkeys:**
  - `wheel_slot_1` through `wheel_slot_8` equip slots directly on foot using live ECS inventory reading (no external cache file) and holster to fists (`wheel_slot_3`) both on foot and in vehicles. `wheel_slot_cycle` (on by default) makes the slot key of the weapon in hand draw the next item in that slot, then fists after the last one; while aiming or shooting it skips fists. `wheel_slot_keys` (on by default) draws each slot's hotkey on its wheel card, and `weapon_wheel_mouse` (on by default) enables mouse steering in the wheel.
  - Picking a weapon closes a toggled wheel; picking an item keeps it open; cancelling without picking reverts to the originally equipped weapon.
- **Toggle Modes, Prompts & Minigames:**
  - `aim_toggle` and `sprint_toggle` (off by default) turn Aim and Sprint into one-press toggles on foot (sprint ends automatically when you stop moving).
  - Context prompts (`prompt_click`, `prompt_back`, `prompt_lb`, `prompt_left`/`right`/`up`/`down`, `focus_*`, `swim_up`/`down`, `catch_photo`) only activate when matching prompts are on screen. `prompt_lb` (`E`) answers ground pickup prompts while leaving loadout containers (weapon lockers, vehicle trunks, and trunkless vehicle backs) on `Tab`.
  - **Mouse wheel zooms scopes/binoculars (`scroll_scope_zoom`, on by default):** While aiming on foot, `aim_zoom_in` / `aim_zoom_out` (and scroll wheel when enabled) zoom rifle scopes, binoculars, and other zoomable sights.
  - **Native stick minigames & keypads:** Break-in minigames (slim jim, lockpick, hotwiring), rotate-stick fishing, diegetic keypads, and script cameras work natively with mouse and keyboard without modifying your in-game difficulty settings.
  - **Engine scheme sync:** While MnK is active on the supported console build, Modern PC and Enhanced PC sync the live control scheme to Classic (and Classic PC syncs to the engine's Default scheme) so melee, sprint, and prompts stay consistent, restoring your saved scheme automatically when switching back to a gamepad.
  - **Mouse wheel as a bindable key:** `WheelUp` and `WheelDown` can be bound to most gameplay, menu, and prompt controls (application hotkeys and hold-only actions such as movement, steering, and drag sticks remain keyboard/button bindings).

In **F1 / F10 → Controls**, mouse sensitivity, invert Y, wheel direction, and vehicle auto-center remain editable even when their environment variables are set. On startup, each row uses the value in `controls.ini` if present, otherwise falling back to `LARP_MOUSE_SENS`, `LARP_MOUSE_INVERT_Y`, `LARP_WHEEL_SCROLL_INVERT`, or `LARP_VEHICLE_AUTO_CENTER`. Changes save to `controls.ini` and take effect immediately.

### Optional Vehicle Controls (off by default)
- **Keyboard driving** (on with the Enhanced PC preset; otherwise `keyboard_driving = 1` in `controls.ini`, or `LARP_KEYBOARD_DRIVING=1`; `keyboard_driving = 0` turns it off with any preset): in the driver's seat (not aircraft), `W` / `S` are gas / brake, `Shift` / `Ctrl` lean, and the right / left mouse buttons are `LB` / `RB`.
- **No vehicle camera auto-center** (`vehicle_auto_center = 0`, or `LARP_VEHICLE_AUTO_CENTER=0`): in a vehicle the camera stays where you left it.
- **Horn / radio / headlights** (`horn = G`, `radio_wheel = Q`, `headlights = H` in `controls.ini`; unbound by default): while driving with `keyboard_driving` on, hold to sound the horn (`LS`), send D-pad Left (radio on foot, indicator / vehicle menu at the wheel), or toggle headlights (`B`). The key's on-foot action is replaced at the wheel.
- **Pilot-seat flight keys** (Classic PC, configurable with the flight bindings in `controls.ini`). Hold `W` to accelerate or climb in a helicopter and `S` to brake or descend. `A` / `D` work the rudder. To take off in a plane, build speed with `W` and keep it held while pulling the nose up with `Num5` or `K`. `Num8` / `I` lower the nose. `Num4` / `J` and `Num6` / `L` roll left and right. `Num+` / `Num-` are alternate throttle keys and `Num7` / `Num9` are alternate rudder keys. `Space` / `Num0` fire and `G` toggles the landing gear. Turn NumLock on to use the numpad. Mouse buttons keep their trigger inputs unless a flight binding claims them. Set `flight_mouse = 1` (or `LARP_FLIGHT_MOUSE=1`) to control pitch and roll with the mouse in the pilot seat.

These require the supported console build (checked at start) and change nothing when left off.

### Puzzle drag (swipe / drag / turn minigames)
Mouse movement normally feeds the right stick as a *speed* (it springs back to the center about 40 ms after the mouse stops) or, with `LARP_MOUSE_CAMERA=direct`, the camera only; the move keys give the left stick eight full-length directions. Minigames that want a stick *held* at an angle, pushed part-way, or turned round smoothly are hard that way.

`left_stick_drag` / `right_stick_drag` (unbound by default; the **Classic PC** profile binds `Mouse4` / `Mouse5`, the side buttons): hold the key and move the mouse; that stick follows the mouse like a thumb on the stick, stays where you leave it while the key is held, and recenters on release. Circling the mouse turns the stick round its rim. The camera pauses while a drag key is held. `stick_drag_range` (mouse counts from center to a full stick, default 400; `LARP_STICK_DRAG_RANGE`) sets how far to move. A side button bound to a drag no longer presses `LB` / `RB` (`Tab` / `Q` still do in the Classic PC profile).

### Customizing Keybinds & Sensitivity (`controls.ini`)
`controls.ini` is **optional** (defaults work automatically without creating it). To customize bindings or sensitivity:
1. Copy [`docs/controls.example.ini`](controls.example.ini) into your main **`Larp\`** folder and rename it to **`controls.ini`** (next to `options.ini`).
2. Edit any key or sensitivity value and restart the game.

F10 saves `controls.ini` as UTF-8. It reads UTF-16 files with a byte order mark and converts them to UTF-8 on the first save. Editing a setting or binding preserves an existing UTF-8 byte order mark. **Reset defaults** in the classic menu writes a fresh UTF-8 file without one.

### Showing PC Key-Cap Button Prompts In-Game
With `LARP_PROMPTS=auto` (the default) key caps are chosen at start when `LARP_CONTROLS=mnk` is set or no controller is connected. Key-cap prompts update live to reflect the active context (gameplay, menus, phone, wheels, Partner Menu, prompts), yield keys you are already holding to the next free binding, and apply live rebinds without a restart. To force key caps even with a pad plugged in, set `LARP_PROMPTS=keys` (or switch the Prompts setting in `F10`).

### Diagnosing Unbound Prompts (`LARP_LOG_HUD=1`)
Setting `LARP_LOG_HUD=1` logs HUD component transitions, camera directors, active on-screen prompt text, and any prompt that falls back to a `base_*` binding (`base fallback shown` / `base fallback press`) so missing context-specific bindings can be identified and added.

---

## 2. PlayStation DualSense / DualSense Edge / DualShock 4

Enhanced `larp.exe` includes **native HID support** over **both USB and Bluetooth** — no third-party remappers needed!

1. **Close DS4Windows and Steam completely** before launching! Both tools intercept or create virtual Xbox controllers that conflict with native HID polling.
2. Connect your DualSense or DualShock 4 via USB or Bluetooth and launch `series-s.cmd` or `series-x.cmd`.
3. **PlayStation Prompts** (`Cross`, `Circle`, `Square`, `Triangle`, `L1`–`R2`, `Touchpad`) activate **automatically** when `LARP_PROMPTS=auto` detects a PlayStation controller.
4. **Full PS5 DualSense Features** activate **automatically** whenever a PlayStation pad is connected — including pads woken from sleep or plugged in **after** `larp` starts (supported console build; Xbox controllers keep stock Xbox rumble and trigger behavior while no PlayStation pad is connected, and `LARP_PROMPTS=auto` is still chosen once at start):
   - **Adaptive Triggers** (`LARP_DS_TRIGGERS=1`, default auto): byte-accurate PS5 trigger effects (`Weapon`, `Feedback`, `MultiFeedback`, `Slope`, `Vibration`, `MultiVibration`) on L2 & R2 over USB and Bluetooth. Active triggers are automatically released (`0x05`) and rumble motors stopped on disconnect and exit so triggers do not stay stiff.
   - **R2 Vehicle Throttle Notch** & **PS5 Rumble Curve**: PS5 70% R2 car throttle bump and PS5 dual-motor rumble split.
   - **Dynamic Light Bar**: follows the title's live PS5 light bar effects (also on DualShock 4 over USB & Bluetooth) unless overridden via `LARP_DS_LIGHTBAR` or F10.
   - **Haptics** (`LARP_DS_HAPTICS`, default auto): plays the title's haptic sounds on the DualSense actuators, over **USB and Bluetooth**.
   - **Controller speaker** (`LARP_DS_SPEAKER`, default auto, USB only): sounds the title sends to the controller play on its built-in speaker, or on headphones plugged into it. Set `0` to keep it silent. `LARP_DS_POLICE_RADIO=0` keeps the police radio on the TV.
   - **PS5 feel** (`LARP_DS_PS5_FEEL`, default on): the PS5 build's haptic strength, engine and camera-shake levels. Set `0` for the Xbox levels.
   - **In-game strength slider:** at `0`, "Vibration & Haptics Strength" now mutes rumble, trigger effects and haptics.
   - **Capacitive Touchpad** (`LARP_DS_TOUCHPAD`, default `auto`/`on`, USB and Bluetooth): on the world map (supported console build), **1-finger drag** pans the map and **2-finger pinch** zooms smoothly around the center reticle; during gameplay, deliberate **4-direction 1-finger swipes** emit D-pad taps (up/down/left/right) with deadzone and duration filtering to ignore accidental thumb brushes. Set `LARP_DS_TOUCHPAD=map` for map pan/pinch only, `split` to also split right-half clicks to `Menu` (left half stays `View`), or `0`/`off` to disable capacitive gestures (physical click stays `View`).
   - **Not with `SDL3.dll`:** if `SDL3.dll` starts (when no Sony pad was present at launch), SDL handles pads and `larp`'s HID reader is not used for triggers/light bar.
5. **Optional Customization** (live in **`F10 → Controls → Pad`**, or via `Larp\bin\launch.ps1`):
   - **DualSense trigger intensity** (`LARP_DS_TRIGGER_STRENGTH`): scale adaptive trigger strength live between `Strong` (default), `Medium`, `Weak`, or `Off`
   - **DualSense light bar** (`LARP_DS_LIGHTBAR`): switch live between `Dynamic (game)`, `Off`, `Blue`, `Red`, `Amber`, `Magenta`, `White` (or set any `#RRGGBB` hex color in env)
   - **DualSense haptics & gain** (`LARP_DS_HAPTICS`, `LARP_HAPTICS_GAIN_DB`): toggle haptics and adjust gain (`0` to `+14 dB`, default `+8 dB`) live in `F10 → Controls`
   - `$env:LARP_DS_TRIGGER_RUMBLE = 'wall'` (use rigid wall instead of 28–80 Hz vibration for scalar trigger rumble fallback)
   - `$env:LARP_PROMPTS = 'xbox'` (if you prefer Xbox ABXY icons on a PlayStation pad)

---

## 3. Native `mods\` Loader

`larp.exe` loads `.dll` and `.asi` mods at startup, without a proxy DLL:

1. Create a **`mods`** folder inside your `Larp\` folder (`Larp\mods\`).
2. Put the mod's `.dll` or `.asi` in it.
3. `LARP_TRAINER=1` shares the pad's buttons with a mod menu that supports it, and holds D-Pad / A / B / LB / RB back from the title while that menu is open.
4. Set `$env:LARP_NO_MODS = '1'` if you want to temporarily boot with all mods disabled.
