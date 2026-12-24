//! Every control the `Key binds` settings show: what it is called, the
//! situation it belongs to and its default keys. The bindings
//! (`super::build_bindings`), both settings menus, the presets and the key
//! conflicts all read this one table.

use std::collections::HashMap;

use super::{is_mouse_vk, parse_vk, vk_matches, vk_name};

/// The situation a control belongs to: a section of the `Key binds` settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Group {
    /// Base controller button assignments used when an on-screen prompt shows them.
    Base,
    /// Shared UI buttons inherited by menus, phone, map, wheels, and prompts.
    Ui,
    OnFoot,
    Aiming,
    Focusing,
    Swimming,
    Quick,
    Wheel,
    VehicleMenu,
    Driving,
    Aircraft,
    Menus,
    Phone,
    Map,
    Prompts,
    Arcade,
    Hotkeys,
}

impl Group {
    pub(crate) const ALL: [Group; 17] = [
        Group::Base,
        Group::Ui,
        Group::OnFoot,
        Group::Aiming,
        Group::Focusing,
        Group::Swimming,
        Group::Quick,
        Group::Wheel,
        Group::VehicleMenu,
        Group::Driving,
        Group::Aircraft,
        Group::Menus,
        Group::Phone,
        Group::Map,
        Group::Prompts,
        Group::Arcade,
        Group::Hotkeys,
    ];

    /// The message key of its heading.
    pub(crate) fn title_key(self) -> &'static str {
        match self {
            Group::Ui => "look.section.keys_ui",
            Group::Base => "look.section.keys_base",
            Group::OnFoot => "look.section.keys_on_foot",
            Group::Aiming => "look.section.keys_aiming",
            Group::Focusing => "look.section.keys_focusing",
            Group::Swimming => "look.section.keys_swimming",
            Group::Quick => "look.section.keys_quick",
            Group::Wheel => "look.section.keys_wheel",
            Group::VehicleMenu => "look.section.keys_vehicle_menu",
            Group::Driving => "look.section.keys_driving",
            Group::Aircraft => "look.section.keys_aircraft",
            Group::Menus => "look.section.keys_menus",
            Group::Phone => "look.section.keys_phone",
            Group::Map => "look.section.keys_map",
            Group::Prompts => "look.section.keys_prompts",
            Group::Arcade => "look.section.keys_arcade",
            Group::Hotkeys => "look.section.keys_hotkeys",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ControlMeta {
    pub(crate) key: &'static str,
    pub(crate) aliases: &'static [&'static str],
    pub(crate) group: Group,
    pub(crate) label: &'static str,
    pub(crate) about: &'static str,
    pub(crate) default_text: &'static str,
}

const fn control(
    key: &'static str,
    aliases: &'static [&'static str],
    group: Group,
    label: &'static str,
    default_text: &'static str,
    about: &'static str,
) -> ControlMeta {
    ControlMeta { key, aliases, group, label, about, default_text }
}

/// Every control, in the order the settings show them.
#[rustfmt::skip]
pub(crate) const CONTROLS: &[ControlMeta] = &[
    control("base_a", &[], Group::Base, "A button", "none", "Base fallback for A when an on-screen prompt shows it and neither a direct override nor a UI button claims the key."),
    control("base_b", &[], Group::Base, "B button", "none", "Presses B when an on-screen prompt shows it and no other section uses this key."),
    control("base_x", &[], Group::Base, "X button", "none", "Presses X when an on-screen prompt shows it and no other section uses this key."),
    control("base_y", &[], Group::Base, "Y button", "none", "Presses Y when an on-screen prompt shows it and no other section uses this key."),
    control("base_lb", &[], Group::Base, "Left bumper", "none", "Presses LB when an on-screen prompt shows it and no other section uses this key."),
    control("base_rb", &[], Group::Base, "Right bumper", "none", "Presses RB when an on-screen prompt shows it and no other section uses this key."),
    control("base_lt", &[], Group::Base, "Left trigger", "none", "Presses LT when an on-screen prompt shows it and no other section uses this key."),
    control("base_rt", &[], Group::Base, "Right trigger", "none", "Presses RT when an on-screen prompt shows it and no other section uses this key."),
    control("base_up", &[], Group::Base, "D-pad up", "none", "Presses D-pad Up when an on-screen prompt shows it and no other section uses this key."),
    control("base_down", &[], Group::Base, "D-pad down", "none", "Presses D-pad Down when an on-screen prompt shows it and no other section uses this key."),
    control("base_left", &[], Group::Base, "D-pad left", "none", "Presses D-pad Left when an on-screen prompt shows it and no other section uses this key."),
    control("base_right", &[], Group::Base, "D-pad right", "none", "Presses D-pad Right when an on-screen prompt shows it and no other section uses this key."),
    control("base_ls", &[], Group::Base, "Left stick click", "none", "Presses L3 when an on-screen prompt shows it and no other section uses this key."),
    control("base_rs", &[], Group::Base, "Right stick click", "none", "Presses R3 when an on-screen prompt shows it and no other section uses this key."),
    control("base_menu", &[], Group::Base, "Menu button", "none", "Presses Menu when an on-screen prompt shows it and no other section uses this key."),
    control("base_view", &[], Group::Base, "View button", "none", "Presses View when an on-screen prompt shows it and no other section uses this key."),

    control("ui_select", &[], Group::Ui, "UI Select / Confirm", "none", "Shared confirm button inherited by menus, phone, map, radio, weapon wheel, arcade, and prompts unless overridden."),
    control("ui_back", &[], Group::Ui, "UI Back / Cancel", "none", "Shared back/close button inherited by menus, phone, map, radio, weapon wheel, and arcade unless overridden. Also closes toggled quick options, partner menu, and toggled cinematic camera."),
    control("ui_x", &[], Group::Ui, "UI Secondary", "none", "Shared X button inherited by menus, phone, radio, weapon wheel, quick options, swimming, and arcade unless overridden."),
    control("ui_y", &[], Group::Ui, "UI Alternate", "none", "Shared Y button inherited by menus, phone, weapon wheel, and arcade unless overridden."),
    control("ui_prev", &[], Group::Ui, "UI Previous", "none", "Shared previous tab/item button inherited by menus, phone, map, quick options, weapon wheel, and prompts unless overridden."),
    control("ui_next", &[], Group::Ui, "UI Next", "none", "Shared next tab/item button inherited by menus, phone, map, quick options, weapon wheel, prompts, and vehicle actions unless overridden."),
    control("ui_up", &[], Group::Ui, "UI Up", "none", "Shared up/scroll-up navigation inherited by menus, phone, radio, and arcade unless overridden."),
    control("ui_down", &[], Group::Ui, "UI Down", "none", "Shared down/scroll-down navigation inherited by menus, phone, radio, and arcade unless overridden."),
    control("ui_left", &[], Group::Ui, "UI Left", "none", "Shared left navigation inherited by menus, phone, and arcade unless overridden."),
    control("ui_right", &[], Group::Ui, "UI Right", "none", "Shared right navigation inherited by menus, phone, and arcade unless overridden."),

    control("move_up", &["moveup"], Group::OnFoot, "Move forward", "W", "Move forward on foot. Also pushes the left stick up in vehicles when Keyboard driving is off."),
    control("move_down", &["movedown"], Group::OnFoot, "Move backward", "S", "Move backward on foot. Also pushes the left stick down in vehicles when Keyboard driving is off."),
    control("move_left", &["moveleft"], Group::OnFoot, "Move left", "A", "Move left on foot. Also steers left in vehicles when Keyboard driving is off."),
    control("move_right", &["moveright"], Group::OnFoot, "Move right", "D", "Move right on foot. Also steers right in vehicles when Keyboard driving is off."),
    control("walk", &[], Group::OnFoot, "Walk, hold", "none", "Hold to walk slowly on foot. Walking speed controls how slow you move."),
    control("sprint", &["a"], Group::OnFoot, "Sprint / Confirm", "Shift, Enter", "Sprints on foot, uses the handbrake when Keyboard driving is off, and confirms prompts."),
    control("jump", &["x"], Group::OnFoot, "Jump / Climb", "Space", "Jumps and climbs on foot and switches weapons in vehicles."),
    control("melee", &[], Group::OnFoot, "Melee", "none", "Melee attack on foot."),
    control("reload", &["b"], Group::OnFoot, "Reload / Cancel", "R, Backspace", "Reloads, melees while aiming, and cancels prompts."),
    control("enter_vehicle", &["y"], Group::OnFoot, "Enter / Exit vehicle", "F", "Enter, hijack, or exit a vehicle."),
    control("interact", &[], Group::OnFoot, "Interact", "E", "Context action on foot, such as talking or using objects. Uses the same button as D-pad Right."),
    control("cover", &["rb"], Group::OnFoot, "Take cover", "Q, Mouse5", "Take cover on foot, or fire from a vehicle when Keyboard driving is off."),
    control("crouch", &["ls"], Group::OnFoot, "Crouch", "Ctrl", "Crouches on foot."),
    control("look_behind", &["rs"], Group::OnFoot, "Look behind", "C, Mouse3", "Look behind your character or vehicle."),
    control("focus", &[], Group::OnFoot, "Focus / Special", "CapsLock", "Activate your character's focus or special ability (L3 + R3)."),
    control("dpad_up", &["dpadup"], Group::OnFoot, "Phone", "Up, 1", "Open your phone, or answer prompts that show D-pad Up."),
    control("waink_it", &[], Group::OnFoot, "WAiNK IT", "none", "Press on foot to open WAiNK IT (holds D-pad Up automatically). Separate from Phone so Phone can stay on the mouse wheel."),
    control("dpad_down", &["dpaddown"], Group::OnFoot, "Show vitals / objective", "Down, 2", "Tap on foot or in vehicles to show vitals, objective, and expanded minimap; hold to open quick options or switch characters."),
    control("vitals_toggle", &[], Group::OnFoot, "Toggle vitals / objective", "none", "Press to keep the vitals and objective HUD (D-pad Down) permanently visible during gameplay, and press again to hide it."),
    control("dpad_left", &["dpadleft"], Group::OnFoot, "Context / Radio", "Left, 3, WheelUp", "Context action on foot, or radio and vehicle controls."),
    control("dpad_right", &["dpadright"], Group::OnFoot, "Context action", "Right, 4, WheelDown", "Context action on foot, or open the partner menu in vehicles."),
    control("view", &["back", "select"], Group::OnFoot, "Map / Change camera", "V", "Hold or press View to open the world map or cycle camera distance and view."),
    control("menu", &["start"], Group::OnFoot, "Pause", "Esc, P, M", "Open the pause menu (Menu button)."),

    control("shoot_key", &["rt"], Group::Aiming, "Shoot / Attack", "Mouse1, X", "Fire your weapon or attack. Replaced by Gas and Drive-by fire while driving with Keyboard driving on."),
    control("aim_key", &["lt"], Group::Aiming, "Aim", "Mouse2, Z", "Aim your weapon or focus on someone. Replaced by Brake / Reverse while driving with Keyboard driving on."),
    control("aim_zoom_in", &[], Group::Aiming, "Zoom in", "none", "Zoom in through scopes and binoculars while aiming (D-pad Up). Outside aiming, this key keeps its normal action."),
    control("aim_zoom_out", &[], Group::Aiming, "Zoom out", "none", "Zoom out through scopes and binoculars while aiming (D-pad Down). Outside aiming, this key keeps its normal action."),
    control("look_up", &[], Group::Aiming, "Look up", "I", "Tilt the camera up using the right stick, useful where mouse look does not apply."),
    control("look_down", &[], Group::Aiming, "Look down", "K", "Tilt the camera down using the right stick, useful where mouse look does not apply."),
    control("look_left", &[], Group::Aiming, "Look left", "J", "Turn the camera left using the right stick, useful where mouse look does not apply."),
    control("look_right", &[], Group::Aiming, "Look right", "L", "Turn the camera right using the right stick, useful where mouse look does not apply."),

    control("focus_main", &[], Group::Focusing, "Main interaction", "none", "While focusing unarmed on someone, picks the main on-screen option (X, A, Y, or B). Keeps its normal action otherwise."),
    control("focus_a", &[], Group::Focusing, "Option A", "none", "While focusing unarmed on someone, chooses the on-screen option shown for A."),
    control("focus_b", &[], Group::Focusing, "Option B", "none", "While focusing unarmed on someone, chooses the on-screen option shown for B."),
    control("focus_y", &[], Group::Focusing, "Option Y", "none", "While focusing unarmed on someone, chooses the on-screen option shown for Y."),

    control("swim_up", &[], Group::Swimming, "Swim up", "none", "Swim toward the surface when swimming prompts are on screen (X)."),
    control("swim_down", &[], Group::Swimming, "Dive", "none", "Dive from the surface or swim down underwater when swimming prompts are on screen (RB)."),

    control("quick_prev", &[], Group::Quick, "Previous option", "none", "Move to the previous quick option while the D-pad Down bar is open (LB)."),
    control("quick_next", &[], Group::Quick, "Next option", "none", "Move to the next quick option while the D-pad Down bar is open (RB)."),
    control("quick_x", &[], Group::Quick, "Quick action X", "none", "Run the X action shown while the D-pad Down bar is open."),
    control("quick_b", &[], Group::Quick, "Quick action B", "none", "Run the B action shown while the D-pad Down bar is open."),
    control("quick_toggle", &[], Group::Quick, "Quick options, toggle", "none", "Press once to open the D-pad Down quick options, and press again or press UI Back to close them."),
    control("quick_menu", &[], Group::Quick, "Quick menu action", "none", "Run the Menu action shown while the D-pad Down bar is open."),
    control("partner_toggle", &[], Group::Quick, "Partner menu, toggle", "none", "Press once to open the D-pad Right partner menu. Picking an option, pressing again, or pressing UI Back closes it."),
    control("partner_a", &[], Group::Quick, "Partner action A", "none", "Run the A action shown while the partner menu is open."),
    control("partner_b", &[], Group::Quick, "Partner action B", "none", "Run the B action shown while the partner menu is open."),
    control("partner_x", &[], Group::Quick, "Partner action X", "none", "Run the X action shown while the partner menu is open."),
    control("partner_y", &[], Group::Quick, "Partner action Y", "none", "Run the Y action shown while the partner menu is open."),
    control("partner_lb", &[], Group::Quick, "Partner action LB", "none", "Run the LB action shown while the partner menu is open."),
    control("partner_swap", &[], Group::Quick, "Partner swap / RB", "none", "Swap partner or run the RB action shown while the partner menu is open."),

    control("weapon_wheel", &["lb"], Group::Wheel, "Weapon wheel, hold", "Tab, Mouse4", "Hold LB to keep the weapon wheel open."),
    control("weapon_wheel_toggle", &[], Group::Wheel, "Weapon wheel, toggle", "none", "Press to open or close the weapon wheel. Picking a weapon closes it, while picking an item keeps it open. Tap to answer LB prompts."),
    control("wheel_close", &[], Group::Wheel, "Close weapon wheel", "none", "Close the weapon wheel if you opened it with the toggle key."),
    control("wheel_prev", &[], Group::Wheel, "Previous slot", "none", "Move one slot counter-clockwise around the weapon wheel."),
    control("wheel_next", &[], Group::Wheel, "Next slot", "none", "Move one slot clockwise around the weapon wheel."),
    control("wheel_item_prev", &[], Group::Wheel, "Previous item in slot", "none", "Switch to the previous weapon or item in the selected slot (LT)."),
    control("wheel_item_next", &[], Group::Wheel, "Next item in slot", "none", "Switch to the next weapon or item in the selected slot (RT)."),
    control("wheel_category", &[], Group::Wheel, "Weapons / Items tab", "none", "Switch between the Weapons and Items tabs in the weapon wheel (RB)."),
    control("wheel_select", &[], Group::Wheel, "Select in wheel", "none", "Equip the highlighted weapon and close the toggled wheel, or use the highlighted item on the Items tab."),
    control("wheel_a", &[], Group::Wheel, "Wheel action A", "none", "Run the weapon wheel action shown for A (attachments, ammo pack, or item use) without closing the wheel."),
    control("wheel_b", &[], Group::Wheel, "Wheel action B", "none", "Run the weapon wheel action shown for B."),
    control("wheel_x", &[], Group::Wheel, "Heal", "none", "Use a healing item while the weapon wheel is open (X)."),
    control("wheel_y", &[], Group::Wheel, "Adrenaline", "none", "Use adrenaline while the weapon wheel is open (Y)."),
    control("wheel_slot_1", &[], Group::Wheel, "Sidearm 1", "none", "Equip your top weapon slot directly on foot, or highlight it while the wheel is open."),
    control("wheel_slot_2", &[], Group::Wheel, "Sidearm 2", "none", "Equip your top-right weapon slot directly on foot, or highlight it while the wheel is open."),
    control("wheel_slot_3", &[], Group::Wheel, "Unarmed / Hand", "none", "Put your weapon away on foot, or highlight the right slot while the wheel is open."),
    control("wheel_slot_4", &[], Group::Wheel, "Equipment", "none", "Equip your bottom-right slot directly on foot, or highlight it while the wheel is open."),
    control("wheel_slot_5", &[], Group::Wheel, "Longarm 1", "none", "Equip your bottom weapon slot directly on foot, or highlight it while the wheel is open."),
    control("wheel_slot_6", &[], Group::Wheel, "Melee", "none", "Equip your bottom-left melee slot directly on foot, or highlight it while the wheel is open."),
    control("wheel_slot_7", &[], Group::Wheel, "Longarm 2", "none", "Equip your left weapon slot directly on foot, or highlight it while the wheel is open."),
    control("wheel_slot_8", &[], Group::Wheel, "Explosive", "none", "Equip your top-left explosive slot directly on foot, or highlight it while the wheel is open."),
    control("radio_wheel", &[], Group::VehicleMenu, "Radio menu, hold", "none", "Hold D-pad Left while driving to open the radio and vehicle menu, or tap for the turn signal. Requires Keyboard driving."),
    control("radio_toggle", &[], Group::VehicleMenu, "Radio menu, toggle", "none", "In any vehicle, press once to open the D-pad Left radio and vehicle menu and press again to close it."),
    control("radio_select", &[], Group::VehicleMenu, "Select", "none", "Confirm the highlighted radio or vehicle menu option (A)."),
    control("radio_prev", &[], Group::VehicleMenu, "Move up", "none", "Move up one row in the radio and vehicle menu (right stick), such as from Radio to Vehicle."),
    control("radio_next", &[], Group::VehicleMenu, "Move down", "none", "Move down one row in the radio and vehicle menu (right stick), such as from Vehicle to Radio."),
    control("radio_station_prev", &[], Group::VehicleMenu, "Previous station / tab", "none", "Switch to the previous radio station or menu tab (LB)."),
    control("radio_station_next", &[], Group::VehicleMenu, "Next station / tab", "none", "Switch to the next radio station or menu tab (RB)."),
    control("radio_x", &[], Group::VehicleMenu, "Other action", "none", "Run the X action shown in the radio and vehicle menu, such as on-demand episodes."),
    control("radio_lt", &[], Group::VehicleMenu, "Left trigger action", "none", "Run the LT action when prompted in the radio and vehicle menu."),
    control("radio_rt", &[], Group::VehicleMenu, "Right trigger action", "none", "Run the RT action when prompted in the radio and vehicle menu."),
    control("radio_close", &[], Group::VehicleMenu, "Close radio menu", "none", "Close the radio and vehicle menu if you opened it with the toggle key."),

    control("drive_gas", &[], Group::Driving, "Gas", "W, X", "Accelerate while driving (RT). Requires Keyboard driving."),
    control("drive_brake", &[], Group::Driving, "Brake / Reverse", "S, Z", "Brake or reverse while driving (LT). Requires Keyboard driving."),
    control("steer_left", &[], Group::Driving, "Steer left", "A", "Steer left while driving. Requires Keyboard driving."),
    control("steer_right", &[], Group::Driving, "Steer right", "D", "Steer right while driving. Requires Keyboard driving."),
    control("lean_forward", &[], Group::Driving, "Lean forward", "Shift", "Lean forward on bikes or push the left stick up while driving. Requires Keyboard driving."),
    control("lean_back", &[], Group::Driving, "Lean back", "Ctrl", "Lean back on bikes or push the left stick down while driving. Requires Keyboard driving."),
    control("handbrake", &[], Group::Driving, "Handbrake", "Space", "Apply the handbrake while driving (A). In cinematic camera, keeps its on-foot action so you can toggle Auto Drive. Requires Keyboard driving."),
    control("drive_fire", &[], Group::Driving, "Drive-by fire", "Mouse1", "Fire from a vehicle in the direction you are aiming (RB). Requires Keyboard driving."),
    control("horn", &[], Group::Driving, "Horn / Nitrous", "none", "Hold to sound the vehicle horn or activate nitrous boost (L3). Requires Keyboard driving."),
    control("headlights", &[], Group::Driving, "Headlights / Duck", "none", "Tap to toggle headlights or hold to duck inside a vehicle. Requires Keyboard driving."),
    control("drive_x", &[], Group::Driving, "Vehicle action", "none", "Answer on-screen prompts that ask for X while driving. Requires Keyboard driving."),
    control("drive_cinematic", &[], Group::Driving, "Cinematic camera", "none", "Hold to use the cinematic camera while driving (B). Also answers driving B prompts. Requires Keyboard driving."),
    control("drive_right", &[], Group::Driving, "Vehicle action / Unhook", "none", "Hold to unhook trailers or jet skis, toggle convertible roofs, or run vehicle D-pad Right prompts. Inherits UI Next if unassigned. Requires Keyboard driving."),

    control("flight_throttle_up", &["flightthrottleup"], Group::Aircraft, "Throttle / Ascend", "none", "Pilot seat only (RT). Hold to speed up in a plane (releases back to cruise) or climb in a helicopter."),
    control("flight_throttle_down", &["flightthrottledown"], Group::Aircraft, "Brake / Descend", "none", "Pilot seat only (LT). Slow down in a plane or descend in a helicopter."),
    control("flight_yaw_left", &["flightyawleft"], Group::Aircraft, "Yaw left", "none", "Pilot seat only (X). Turn the rudder left."),
    control("flight_yaw_right", &["flightyawright"], Group::Aircraft, "Yaw right", "none", "Pilot seat only (B). Turn the rudder right."),
    control("flight_pitch_down", &["flightpitchdown"], Group::Aircraft, "Pitch down", "none", "Pilot seat only. Tilt the nose down."),
    control("flight_pitch_up", &["flightpitchup"], Group::Aircraft, "Pitch up", "none", "Pilot seat only. Tilt the nose up to take off and climb."),
    control("flight_roll_left", &["flightrollleft"], Group::Aircraft, "Roll left", "none", "Pilot seat only. Bank the aircraft to the left."),
    control("flight_roll_right", &["flightrollright"], Group::Aircraft, "Roll right", "none", "Pilot seat only. Bank the aircraft to the right."),
    control("flight_fire", &["flightfire"], Group::Aircraft, "Fire weapons", "none", "Pilot seat only (RB). Fire the aircraft's weapons."),
    control("flight_gear", &["flightgear"], Group::Aircraft, "Landing gear", "none", "Pilot seat only (L3). Raise or lower the landing gear."),
    control("flight_look", &[], Group::Aircraft, "Look around, hold", "none", "Pilot seat only, when Mouse steers aircraft is on. Hold to move the camera with the mouse instead of steering."),

    control("menu_select", &[], Group::Menus, "Select", "none", "Confirm the highlighted option in game menus (A)."),
    control("menu_back", &[], Group::Menus, "Back", "none", "Go back or close the current menu (B)."),
    control("menu_tab_prev", &[], Group::Menus, "Previous tab", "none", "Switch to the tab on the left in game menus (LB)."),
    control("menu_tab_next", &[], Group::Menus, "Next tab", "none", "Switch to the tab on the right in game menus (RB)."),
    control("menu_up", &[], Group::Menus, "Move up", "none", "Move up in game menus (D-pad Up)."),
    control("menu_down", &[], Group::Menus, "Move down", "none", "Move down in game menus (D-pad Down)."),
    control("menu_left", &[], Group::Menus, "Move left", "none", "Move left in game menus (D-pad Left)."),
    control("menu_right", &[], Group::Menus, "Move right", "none", "Move right in game menus (D-pad Right)."),
    control("menu_side_prev", &[], Group::Menus, "Horizontal previous", "none", "Move left in single-row menus, such as a console game list (D-pad Left). Takes priority over up and down keys there."),
    control("menu_side_next", &[], Group::Menus, "Horizontal next", "none", "Move right in single-row menus, such as a console game list (D-pad Right). Takes priority over up and down keys there."),
    control("menu_x", &[], Group::Menus, "Secondary action", "none", "Press X in game menus. If unset, uses your gameplay X key."),
    control("menu_y", &[], Group::Menus, "Alternate action", "none", "Press Y in game menus. If unset, uses your gameplay Y key."),
    control("menu_look", &[], Group::Menus, "Turn camera, hold", "none", "In menus such as shops, hold and move the mouse to rotate the view. Centers again when released."),

    control("phone_select", &[], Group::Phone, "Select", "none", "Confirm on the phone (A). You can still walk and drive with the phone out, so avoid keys used for movement."),
    control("phone_back", &[], Group::Phone, "Back", "none", "Go back on the phone, or put the phone away (B)."),
    control("phone_left", &[], Group::Phone, "Move left", "none", "Move left on the phone (D-pad Left)."),
    control("phone_right", &[], Group::Phone, "Move right", "none", "Move right on the phone (D-pad Right)."),
    control("phone_up", &[], Group::Phone, "Move up / Scroll up", "none", "Move up on the phone (D-pad Up), or scroll up when a screen uses the right stick."),
    control("phone_down", &[], Group::Phone, "Move down / Scroll down", "none", "Move down on the phone (D-pad Down), or scroll down when a screen uses the right stick."),
    control("phone_side_prev", &[], Group::Phone, "Horizontal previous", "none", "Step backward through apps on the phone home screen or adjust left-right sliders (D-pad Left). Takes priority over up and down keys there."),
    control("phone_side_next", &[], Group::Phone, "Horizontal next", "none", "Step forward through apps on the phone home screen or adjust left-right sliders (D-pad Right). Takes priority over up and down keys there."),
    control("phone_tab_prev", &[], Group::Phone, "Previous tab", "none", "Switch to the tab on the left on the phone (LB)."),
    control("phone_tab_next", &[], Group::Phone, "Next tab", "none", "Switch to the tab on the right on the phone (RB)."),
    control("phone_x", &[], Group::Phone, "Secondary action", "none", "Press X on the phone. If unset, uses your gameplay X key."),
    control("phone_y", &[], Group::Phone, "Alternate action", "none", "Press Y on the phone. If unset, uses your gameplay Y key."),

    control("map_select", &[], Group::Map, "Select / Waypoint", "Mouse1", "Place a waypoint under the cursor or select the marker there (A)."),
    control("map_drag", &[], Group::Map, "Pan map, hold", "Mouse1, Mouse3", "Hold and move the mouse to pan the map. Mouse buttons only. Clicking without dragging still runs that button's other action."),
    control("map_action", &[], Group::Map, "Secondary action", "Mouse3", "Run the X action shown on the map."),
    control("map_back", &[], Group::Map, "Back", "Mouse2", "Go back or close the map (B)."),
    control("map_tab_prev", &[], Group::Map, "Previous tab", "Mouse4", "Switch to the pause menu tab on the left (LB)."),
    control("map_tab_next", &[], Group::Map, "Next tab", "Mouse5", "Switch to the pause menu tab on the right (RB)."),
    control("map_zoom_in", &[], Group::Map, "Zoom in", "WheelUp", "Zoom the map in around the cursor (RT)."),
    control("map_zoom_out", &[], Group::Map, "Zoom out", "WheelDown", "Zoom the map out around the cursor (LT)."),
    control("map_side_menu", &[], Group::Map, "Side menu", "none", "Open the map's side list (D-pad Right)."),
    control("map_list_up", &[], Group::Map, "Side list up", "none", "Move up in the map's side list (D-pad Up)."),
    control("map_list_down", &[], Group::Map, "Side list down", "none", "Move down in the map's side list (D-pad Down)."),
    control("map_list_left", &[], Group::Map, "Side list icons", "none", "Move from the map's side list to the icon bar beside it (D-pad Left)."),
    control("map_list_right", &[], Group::Map, "Side list entries", "none", "Move from the icon bar into the map's side list (D-pad Right)."),

    control("prompt_click", &[], Group::Prompts, "Answer prompt", "none", "On foot and unarmed, answers on-screen prompts that ask for A or RB. With a weapon drawn, keeps shooting. Items you inspect use menu keys."),
    control("prompt_back", &[], Group::Prompts, "Cancel prompt", "none", "On foot and unarmed, presses B when prompts offer both A and B."),
    control("prompt_lb", &[], Group::Prompts, "Pick up / Interact", "none", "Pick up items and answer prompts that show LB on a controller. If unset, your weapon wheel key handles it."),
    control("prompt_left", &[], Group::Prompts, "Prompt option left", "none", "Press D-pad Left when an on-screen prompt shows it, such as switching targets."),
    control("prompt_right", &[], Group::Prompts, "Prompt option right", "none", "Press D-pad Right when an on-screen prompt shows it, such as switching targets."),
    control("prompt_up", &[], Group::Prompts, "Prompt list up", "none", "Move up in an on-screen prompt list confirmed with A (D-pad Up)."),
    control("prompt_down", &[], Group::Prompts, "Prompt list down", "none", "Move down in an on-screen prompt list confirmed with A (D-pad Down)."),
    control("catch_photo", &[], Group::Prompts, "Photograph catch", "none", "Take a photo when holding up a fish you caught and the photo prompt is on screen (A)."),
    control("left_stick_drag", &[], Group::Prompts, "Drag left stick, hold", "none", "Hold and move the mouse to position the left stick for sliding and turning puzzles. Centers again when released."),
    control("right_stick_drag", &[], Group::Prompts, "Drag right stick, hold", "none", "Hold and move the mouse to position the right stick for dials, lockpicking, and rotating puzzles. Centers again when released."),
    control("right_stick_mouse", &["rightstickmouse"], Group::Prompts, "Mouse as right stick, hold", "Alt", "With Direct mouse camera, hold to move the right stick with the mouse instead of the camera."),

    control("arcade_a", &[], Group::Arcade, "Select / Action", "none", "Press A in in-game console games. Movement keys stay on the left stick."),
    control("arcade_b", &[], Group::Arcade, "Back", "none", "Press B in in-game console games."),
    control("arcade_x", &[], Group::Arcade, "Secondary action", "none", "Press X in in-game console games."),
    control("arcade_y", &[], Group::Arcade, "Reset", "none", "Press Y in in-game console games."),
    control("arcade_pause", &[], Group::Arcade, "Pause", "none", "Open the pause menu in in-game console games (View)."),
    control("arcade_up", &[], Group::Arcade, "Up", "none", "Press D-pad Up in console games that use the D-pad. Others use your movement keys."),
    control("arcade_down", &[], Group::Arcade, "Down", "none", "Press D-pad Down in console games that use the D-pad. Others use your movement keys."),
    control("arcade_left", &[], Group::Arcade, "Left", "none", "Press D-pad Left in console games that use the D-pad. Others use your movement keys."),
    control("arcade_right", &[], Group::Arcade, "Right", "none", "Press D-pad Right in console games that use the D-pad. Others use your movement keys."),

    control("settings_menu", &[], Group::Hotkeys, "Settings menu", "F1, F10", "Open or close this menu. If cleared, F10 still opens it. On a controller, press View + Menu."),
    control("perf_overlay", &[], Group::Hotkeys, "Performance overlay", "F3", "Cycle the performance overlay between Off, Full, and Mini."),
    control("screenshot", &[], Group::Hotkeys, "Screenshot", "F12", "Save a full-resolution screenshot."),
    control("first_person", &[], Group::Hotkeys, "First-person camera", "F7", "Switch first-person camera on or off."),
    control("auto_center", &[], Group::Hotkeys, "Driving camera auto-center", "F8", "Cycle driving camera auto-center between Off, Auto, and On."),
    control("on_foot_mode", &[], Group::Hotkeys, "On-foot keys in vehicles", "F5", "Temporarily turn Keyboard driving off or on for vehicle scenes that need on-foot keys."),
    control("release_mouse", &[], Group::Hotkeys, "Release mouse cursor", "F6", "Unlock the mouse cursor from the game window, or lock it back in."),
    control("sensitivity_down", &[], Group::Hotkeys, "Lower mouse sensitivity", "LBracket", "Lower mouse sensitivity by one step."),
    control("sensitivity_up", &[], Group::Hotkeys, "Raise mouse sensitivity", "RBracket", "Raise mouse sensitivity by one step."),
];

pub(crate) fn meta(key: &str) -> Option<&'static ControlMeta> {
    CONTROLS.iter().find(|m| m.key == key)
}

/// Xbox button glyph (or `PadGlyph::App` for app-exclusive actions) for `key`.
pub(crate) fn glyph_of(key: &str) -> larp_gpu::overlay::PadGlyph {
    use larp_gpu::overlay::PadGlyph as G;
    match key {
        "base_a" | "sprint" | "focus_a" | "wheel_a" | "radio_select" | "handbrake"
        | "menu_select" | "phone_select" | "map_select" | "catch_photo" | "arcade_a"
        | "partner_a" => G::A,
        "base_b" | "reload" | "focus_b" | "quick_b" | "wheel_b" | "flight_yaw_right"
        | "menu_back" | "phone_back" | "map_back" | "prompt_back" | "arcade_b"
        | "drive_cinematic" | "partner_b" => G::B,
        "base_x" | "jump" | "swim_up" | "quick_x" | "wheel_x" | "radio_x" | "drive_x"
        | "flight_yaw_left" | "menu_x" | "phone_x" | "map_action" | "arcade_x"
        | "partner_x" => G::X,
        "base_y" | "enter_vehicle" | "focus_y" | "wheel_y" | "menu_y" | "phone_y"
        | "arcade_y" | "partner_y" => G::Y,
        "base_lb" | "quick_prev" | "weapon_wheel" | "radio_station_prev" | "menu_tab_prev"
        | "phone_tab_prev" | "map_tab_prev" | "prompt_lb" | "partner_lb" => G::Lb,
        "base_rb" | "cover" | "swim_down" | "quick_next" | "wheel_category"
        | "radio_station_next" | "drive_fire" | "flight_fire" | "menu_tab_next"
        | "phone_tab_next" | "map_tab_next" | "partner_swap" => G::Rb,
        "base_lt" | "aim_key" | "wheel_item_prev" | "radio_lt" | "drive_brake"
        | "flight_throttle_down" | "map_zoom_out" => G::Lt,
        "base_rt" | "shoot_key" | "wheel_item_next" | "radio_rt" | "drive_gas"
        | "flight_throttle_up" | "map_zoom_in" => G::Rt,
        "base_ls" | "crouch" | "horn" | "flight_gear" => G::Ls,
        "base_rs" | "look_behind" => G::Rs,
        "focus" => G::LsRs,
        "move_up" | "move_down" | "move_left" | "move_right" | "steer_left" | "steer_right"
        | "lean_forward" | "lean_back" | "flight_pitch_down" | "flight_pitch_up"
        | "flight_roll_left" | "flight_roll_right" => G::LStick,
        "look_up" | "look_down" | "look_left" | "look_right" | "radio_prev" | "radio_next"
        | "menu_look" => G::RStick,
        "base_up" | "dpad_up" | "waink_it" | "aim_zoom_in" | "menu_up" | "phone_up"
        | "map_list_up" | "prompt_up" | "arcade_up" => G::DpadUp,
        "base_down" | "dpad_down" | "aim_zoom_out" | "menu_down" | "phone_down"
        | "map_list_down" | "prompt_down" | "arcade_down" => G::DpadDown,
        "base_left" | "dpad_left" | "radio_wheel" | "menu_left" | "menu_side_prev"
        | "phone_left" | "phone_side_prev" | "map_list_left" | "prompt_left" | "arcade_left" => {
            G::DpadLeft
        }
        "base_right" | "interact" | "dpad_right" | "drive_right" | "menu_right"
        | "menu_side_next" | "phone_right" | "phone_side_next" | "map_side_menu"
        | "map_list_right" | "prompt_right" | "arcade_right" => G::DpadRight,
        "base_view" | "view" | "arcade_pause" => G::View,
        "base_menu" | "menu" | "quick_menu" => G::Menu,
        _ => G::App,
    }
}

/// App hotkeys take keyboard keys only: they are read before the
/// mouse, and a preset leaves the ones the player set as they are.
pub(crate) fn is_keyboard_only_control(control_key: &str) -> bool {
    meta(control_key).is_some_and(|m| m.group == Group::Hotkeys)
}

/// The keys `text` names, each once; `None` when it names none and does not
/// say `none` either.
fn named_keys(text: &str) -> Option<Vec<u8>> {
    let text = text.trim();
    if text.eq_ignore_ascii_case("none") || text.eq_ignore_ascii_case("unbound") {
        return Some(Vec::new());
    }
    let mut keys = Vec::new();
    for vk in text.split(',').filter_map(|part| parse_vk(part.trim())) {
        if !keys.contains(&vk) {
            keys.push(vk);
        }
    }
    (!keys.is_empty()).then_some(keys)
}

/// `vks` as `controls.ini` has them.
pub(super) fn keys_text(vks: &[u8]) -> String {
    if vks.is_empty() {
        "none".to_owned()
    } else {
        vks.iter().map(|&vk| vk_name(vk)).collect::<Vec<_>>().join(", ")
    }
}

/// Shared `ui_*` control inherited by `key` when unassigned in `controls.ini`.
pub(crate) fn ui_parent(key: &str) -> Option<&'static str> {
    Some(match key {
        "menu_select" | "phone_select" | "map_select" | "radio_select" | "arcade_a" | "focus_main"
        | "prompt_click" | "wheel_select" | "partner_a" => "ui_select",
        "menu_back" | "phone_back" | "map_back" | "radio_close" | "wheel_close" | "arcade_b"
        | "prompt_back" => "ui_back",
        "menu_x" | "phone_x" | "radio_x" | "wheel_x" | "quick_x" | "swim_up" | "arcade_x"
        | "partner_x" => "ui_x",
        "menu_y" | "phone_y" | "wheel_y" | "arcade_y" | "partner_y" => "ui_y",
        "menu_tab_prev" | "phone_tab_prev" | "map_tab_prev" | "quick_prev" | "wheel_item_prev"
        | "prompt_left" | "radio_station_prev" | "partner_lb" => "ui_prev",
        "menu_tab_next" | "phone_tab_next" | "map_tab_next" | "quick_next" | "wheel_item_next"
        | "prompt_right" | "radio_station_next" | "drive_right" | "partner_swap" => "ui_next",
        "menu_up" | "phone_up" | "arcade_up" | "radio_prev" | "map_list_up" | "prompt_up" => "ui_up",
        "menu_down" | "phone_down" | "arcade_down" | "radio_next" | "map_list_down"
        | "prompt_down" => "ui_down",
        "menu_left" | "phone_left" | "arcade_left" | "map_list_left" => "ui_left",
        "menu_right" | "phone_right" | "arcade_right" | "map_list_right" => "ui_right",
        _ => return None,
    })
}

/// Runtime `base_*` prompt fallback for `key` when neither a direct override nor
/// a shared UI button provides keys (and `key` is not explicitly disabled via `none`).
pub(crate) fn base_fallback(key: &str) -> Option<&'static str> {
    Some(match key {
        "sprint" | "handbrake"
        | "menu_select" | "phone_select" | "map_select" | "radio_select" | "arcade_a" | "focus_a"
        | "prompt_click" | "wheel_a" | "catch_photo" | "partner_a" => "base_a",
        "reload" | "melee" | "flight_yaw_right"
        | "menu_back" | "phone_back" | "map_back" | "radio_close" | "arcade_b" | "focus_b"
        | "prompt_back" | "quick_b" | "wheel_b" | "drive_cinematic" | "partner_b" => "base_b",
        "jump" | "headlights" | "flight_yaw_left"
        | "menu_x" | "phone_x" | "map_action" | "radio_x" | "arcade_x" | "quick_x" | "swim_up"
        | "wheel_x" | "drive_x" | "partner_x" => "base_x",
        "enter_vehicle"
        | "menu_y" | "phone_y" | "arcade_y" | "focus_y" | "wheel_y" | "partner_y" => "base_y",
        "weapon_wheel"
        | "menu_tab_prev" | "phone_tab_prev" | "map_tab_prev" | "quick_prev"
        | "radio_station_prev" | "prompt_lb" | "partner_lb" => "base_lb",
        "cover" | "drive_fire" | "flight_fire"
        | "menu_tab_next" | "phone_tab_next" | "map_tab_next" | "quick_next"
        | "radio_station_next" | "swim_down" | "wheel_category" | "partner_swap" => "base_rb",
        "aim_key" | "flight_throttle_down"
        | "wheel_item_prev" | "radio_lt" | "map_zoom_out" => "base_lt",
        "shoot_key" | "flight_throttle_up"
        | "wheel_item_next" | "radio_rt" | "map_zoom_in" => "base_rt",
        "dpad_up" | "aim_zoom_in"
        | "menu_up" | "phone_up" | "arcade_up" | "map_list_up" | "prompt_up" => "base_up",
        "dpad_down" | "aim_zoom_out"
        | "menu_down" | "phone_down" | "arcade_down" | "map_list_down" | "prompt_down" => "base_down",
        "dpad_left" | "radio_wheel" | "menu_side_prev" | "phone_side_prev"
        | "menu_left" | "phone_left" | "arcade_left" | "map_list_left" | "prompt_left" => "base_left",
        "dpad_right" | "interact" | "menu_side_next" | "phone_side_next"
        | "menu_right" | "phone_right" | "arcade_right" | "map_list_right" | "prompt_right"
        | "drive_right" | "map_side_menu" => "base_right",
        "crouch" | "horn" | "flight_gear" => "base_ls",
        "look_behind" => "base_rs",
        "menu" | "quick_menu" => "base_menu",
        "view" | "arcade_pause" => "base_view",
        _ => return None,
    })
}

pub(crate) fn blocks_base_on_none(key: &str) -> bool {
    matches!(
        key,
        "menu_select"
            | "menu_back"
            | "menu_x"
            | "menu_y"
            | "menu_tab_prev"
            | "menu_tab_next"
            | "menu_up"
            | "menu_down"
            | "menu_left"
            | "menu_right"
            | "phone_select"
            | "phone_back"
            | "phone_x"
            | "phone_y"
            | "phone_tab_prev"
            | "phone_tab_next"
            | "phone_up"
            | "phone_down"
            | "phone_left"
            | "phone_right"
            | "map_select"
            | "map_back"
            | "map_action"
            | "map_tab_prev"
            | "map_tab_next"
            | "map_zoom_out"
            | "map_zoom_in"
            | "map_list_up"
            | "map_list_down"
            | "map_list_left"
            | "map_list_right"
            | "map_side_menu"
            | "arcade_a"
            | "arcade_b"
            | "arcade_x"
            | "arcade_y"
            | "arcade_pause"
            | "arcade_up"
            | "arcade_down"
            | "arcade_left"
            | "arcade_right"
            | "wheel_a"
            | "wheel_b"
            | "wheel_x"
            | "wheel_y"
            | "wheel_category"
            | "wheel_item_prev"
            | "wheel_item_next"
            | "radio_select"
            | "radio_close"
            | "radio_x"
            | "radio_station_prev"
            | "radio_station_next"
            | "radio_lt"
            | "radio_rt"
            | "quick_prev"
            | "quick_next"
            | "quick_x"
            | "quick_b"
            | "quick_menu"
            | "partner_a"
            | "partner_b"
            | "partner_x"
            | "partner_y"
            | "partner_lb"
            | "partner_swap"
            | "drive_x"
            | "drive_cinematic"
            | "drive_right"
    )
}

pub(crate) fn blocks_fallback_on_none(key: &str) -> bool {
    blocks_base_on_none(key) || ui_parent(key).is_some()
}

/// Where a control's active keys come from in the fallback chain:
/// Direct override (`Own`) > Shared UI button (`Ui`) > Built-in default (`Default`) > Base assignment (`Base`, when prompted).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    Own,
    Ui(&'static str),
    Default,
    Base(&'static str),
    Disabled,
    Unset,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Resolved {
    pub(crate) keys: Vec<u8>,
    pub(crate) source: Source,
    /// Inherited keys that yielded to a direct key read in the same situation.
    pub(crate) yielded: Vec<(u8, &'static str)>,
}

/// Whether `key` has an explicit entry in `entries` (via itself or an alias).
fn explicit_keys(entries: &HashMap<String, String>, m: &ControlMeta) -> Option<Vec<u8>> {
    m.aliases
        .iter()
        .chain([&m.key])
        .find_map(|&name| entries.get(name).and_then(|text| named_keys(text)))
}

/// Direct keys (explicit override or non-none built-in default), without UI inheritance.
fn direct_keys(entries: &HashMap<String, String>, m: &ControlMeta) -> Option<(Vec<u8>, Source)> {
    if let Some(vks) = explicit_keys(entries, m) {
        return Some(if vks.is_empty() { (vks, Source::Disabled) } else { (vks, Source::Own) });
    }
    if ui_parent(m.key).is_none() {
        let def = named_keys(m.default_text).unwrap_or_default();
        if !def.is_empty() {
            return Some((def, Source::Default));
        }
    }
    None
}

/// Whether `key` is explicitly disabled via `none` in `entries`.
pub(crate) fn is_disabled(entries: &HashMap<String, String>, key: &str) -> bool {
    meta(key).is_some_and(|m| explicit_keys(entries, m).is_some_and(|vks| vks.is_empty()))
}

/// Resolves `key` through the full hierarchy:
/// 1. Direct override (`Own`) or explicit `none` (`Disabled`)
/// 2. Shared `ui_*` button (`Ui`), yielding keys claimed by direct controls with overlapping `read_in` (exempting `SHARED`)
/// 3. Built-in default (`Default`)
/// 4. Runtime `base_*` prompt fallback (`Base`, empty static keys; active when prompted)
pub(crate) fn resolve(entries: &HashMap<String, String>, key: &str) -> Resolved {
    let Some(m) = meta(key) else {
        return Resolved { keys: Vec::new(), source: Source::Unset, yielded: Vec::new() };
    };
    let active_base = || -> Option<&'static str> {
        let base = base_fallback(m.key)?;
        meta(base)
            .and_then(|bm| explicit_keys(entries, bm))
            .is_some_and(|vks| !vks.is_empty())
            .then_some(base)
    };
    if let Some(vks) = explicit_keys(entries, m) {
        if !vks.is_empty() {
            return Resolved { keys: vks, source: Source::Own, yielded: Vec::new() };
        }
        if !blocks_base_on_none(m.key)
            && let Some(base) = active_base()
        {
            return Resolved { keys: Vec::new(), source: Source::Base(base), yielded: Vec::new() };
        }
        return Resolved { keys: Vec::new(), source: Source::Disabled, yielded: Vec::new() };
    }
    let mut yielded = Vec::new();
    let mut yielded_ui = None;
    if let Some(parent) = ui_parent(m.key) {
        let parent_keys = meta(parent)
            .and_then(|pm| explicit_keys(entries, pm))
            .unwrap_or_default();
        if !parent_keys.is_empty() {
            let mask = read_in(m);
            let mut kept = Vec::new();
            for vk in parent_keys {
                let taker = CONTROLS.iter().find(|other| {
                    other.key != m.key
                        && other.group != Group::Ui
                        && (read_in(other) & mask) != 0
                        && !SHARED
                            .iter()
                            .any(|&(a, b)| (a, b) == (m.key, other.key) || (b, a) == (m.key, other.key))
                        && direct_keys(entries, other)
                            .is_some_and(|(vks, _)| vks.iter().any(|&k| vk_matches(k, vk)))
                });
                if let Some(other) = taker {
                    yielded.push((vk, other.key));
                } else {
                    kept.push(vk);
                }
            }
            if !kept.is_empty() {
                return Resolved { keys: kept, source: Source::Ui(parent), yielded };
            }
            yielded_ui = Some(parent);
        }
    }
    let def = named_keys(m.default_text).unwrap_or_default();
    if !def.is_empty() {
        return Resolved { keys: def, source: Source::Default, yielded };
    }
    if let Some(base) = active_base() {
        return Resolved { keys: Vec::new(), source: Source::Base(base), yielded };
    }
    if let Some(parent) = yielded_ui {
        return Resolved { keys: Vec::new(), source: Source::Ui(parent), yielded };
    }
    Resolved { keys: Vec::new(), source: Source::Unset, yielded: Vec::new() }
}

/// The keys of control `key`: direct override, else shared UI button (with yields), else built-in default.
pub(super) fn keys_of(entries: &HashMap<String, String>, key: &str) -> Vec<u8> {
    resolve(entries, key).keys
}

/// Usage summary for a shared `Group::Ui` or `Group::Base` control:
/// `(inheriting_keys, overridden_keys, disabled_keys)`.
pub(crate) fn shared_usage(
    entries: &HashMap<String, String>,
    shared_key: &str,
) -> (Vec<&'static str>, Vec<&'static str>, Vec<&'static str>) {
    let mut inherited = Vec::new();
    let mut overridden = Vec::new();
    let mut disabled = Vec::new();
    for m in CONTROLS {
        let links = ui_parent(m.key) == Some(shared_key) || base_fallback(m.key) == Some(shared_key);
        if !links {
            continue;
        }
        if ui_parent(m.key) == Some(shared_key) && is_disabled(entries, m.key) {
            disabled.push(m.key);
            continue;
        }
        match resolve(entries, m.key).source {
            Source::Ui(p) | Source::Base(p) if p == shared_key => inherited.push(m.key),
            Source::Own => overridden.push(m.key),
            Source::Disabled => disabled.push(m.key),
            _ => {}
        }
    }
    (inherited, overridden, disabled)
}

/// Whether `key` has a fallback layer (`ui_*`, `base_*`, or non-none built-in default)
/// to return to when cleared.
pub(crate) fn has_fallback(key: &str) -> bool {
    ui_parent(key).is_some()
        || base_fallback(key).is_some()
        || meta(key).is_some_and(|m| m.default_text != "none")
}

/// Where a control's keys are read, a bit each: two controls that share a
/// key get in each other's way only where both are read. Aiming, the weapon
/// wheel, driving, flying, menus, the map and prompts take their keys first,
/// so a key may have one job on foot and another there. A control of play on
/// foot that has no row of its own for the wheel or the pilot's seat is read
/// there too: a horn on the key that leaves the vehicle would lock you in.
fn read_in(m: &ControlMeta) -> u32 {
    const GAMEPLAY: u32 = 1;
    const ZOOM: u32 = 1 << 1;
    const WHEEL: u32 = 1 << 2;
    const RADIO: u32 = 1 << 3;
    const PROMPTS: u32 = 1 << 4;
    const DRIVING: u32 = 1 << 5;
    const FLYING: u32 = 1 << 6;
    /// With the phone out: it leaves walking and driving their keys.
    const WALKING: u32 = 1 << 7;
    const PEDALS: u32 = 1 << 8;
    const MENUS: u32 = 1 << 9;
    const QUICK: u32 = 1 << 14;
    const PHONE_SIDE: u32 = 1 << 15;
    const MENU_SIDE: u32 = 1 << 18;
    const PARTNER: u32 = 1 << 21;
    const PHONE_SIDE_WALK: u32 = 1 << 22;
    const PHONE_SIDE_PEDALS: u32 = 1 << 23;
    match (m.group, m.key) {
        (Group::Hotkeys, _) => u32::MAX,
        (Group::Ui, _) => 1 << 20,
        (Group::Base, _) => 1 << 17,
        (_, "aim_zoom_in" | "aim_zoom_out") => ZOOM,
        (_, "weapon_wheel" | "weapon_wheel_toggle") => GAMEPLAY | WHEEL | DRIVING | FLYING | ZOOM,
        (_, "vitals_toggle") => GAMEPLAY | DRIVING | FLYING | ZOOM,
        (_, "waink_it" | "aim_key" | "shoot_key") => GAMEPLAY | ZOOM,
        (
            _,
            "enter_vehicle" | "look_behind" | "focus" | "dpad_up" | "dpad_down" | "dpad_left" | "dpad_right" | "view" | "menu",
        ) => GAMEPLAY | DRIVING | FLYING,
        (_, "wheel_slot_3") => GAMEPLAY | WHEEL | DRIVING | ZOOM,
        (_, "wheel_slot_1" | "wheel_slot_2" | "wheel_slot_4") => GAMEPLAY | WHEEL | ZOOM,
        (_, "wheel_slot_5" | "wheel_slot_6" | "wheel_slot_7" | "wheel_slot_8") => GAMEPLAY | WHEEL | ZOOM,
        (Group::Wheel, _) => WHEEL,
        (_, "radio_wheel") => DRIVING | RADIO,
        (_, "radio_toggle") => DRIVING | FLYING | RADIO,
        (_, "partner_toggle") => GAMEPLAY | DRIVING | FLYING | PARTNER | ZOOM,
        (_, "quick_toggle") => GAMEPLAY | DRIVING | FLYING | QUICK | ZOOM,
        (Group::VehicleMenu, _) => RADIO,
        (
            _,
            "prompt_click" | "prompt_back" | "prompt_left" | "prompt_right" | "prompt_up" | "prompt_down",
        ) => PROMPTS,
        (_, "catch_photo") => 1 << 16,
        // Not where a choice to the right or A is prompted too.
        (_, "prompt_lb") => 1 << 19,
        (_, "move_up" | "move_down" | "move_left" | "move_right") => GAMEPLAY | WALKING | PHONE_SIDE_WALK,
        (Group::OnFoot | Group::Aiming | Group::Prompts, _) => GAMEPLAY,
        (_, "drive_gas" | "drive_brake" | "steer_left" | "steer_right") => DRIVING | PEDALS | PHONE_SIDE_PEDALS,
        (Group::Driving, _) => DRIVING,
        (Group::Aircraft, _) => FLYING,
        (_, "phone_side_prev" | "phone_side_next") => PHONE_SIDE_WALK | PHONE_SIDE_PEDALS | PHONE_SIDE,
        (_, "phone_up" | "phone_down" | "phone_left" | "phone_right") => WALKING | PEDALS,
        (Group::Phone, _) => WALKING | PEDALS | PHONE_SIDE,
        (_, "menu_side_prev" | "menu_side_next") => MENU_SIDE,
        (_, "menu_up" | "menu_down" | "menu_left" | "menu_right") => MENUS,
        (Group::Menus, _) => MENUS | MENU_SIDE,
        (Group::Map, _) => 1 << 10,
        (Group::Focusing, _) => 1 << 11,
        (Group::Arcade, _) => 1 << 12,
        (Group::Swimming, _) => 1 << 13,
        (_, "partner_a" | "partner_b" | "partner_x" | "partner_y" | "partner_lb" | "partner_swap") => PARTNER,
        (Group::Quick, _) => QUICK,
    }
}

/// Pairs that may share a key: a click selects and a drag pans, Classic's
/// crouch key leans back on a motorcycle, and vehicle D-pad overrides match their on-foot D-pad.
const SHARED: [(&str, &str); 5] = [
    ("map_select", "map_drag"),
    ("map_action", "map_drag"),
    ("reload", "lean_back"),
    ("dpad_left", "radio_wheel"),
    ("dpad_right", "drive_right"),
];

/// The keys of every control, in the order of [`CONTROLS`].
pub(super) fn all_keys(entries: &HashMap<String, String>) -> Vec<Vec<u8>> {
    CONTROLS.iter().map(|m| keys_of(entries, m.key)).collect()
}

/// Another control with a key of one, and that key.
#[derive(Clone, Copy, Debug)]
pub(super) struct Sharer {
    pub(super) vk: u8,
    pub(super) control: &'static ControlMeta,
    /// Both are read at once. Otherwise each has the key in its own situation.
    pub(super) clash: bool,
}

/// The other controls with a key of `CONTROLS[at]`, clashes first; `keys` are
/// [`all_keys`].
pub(super) fn sharers(keys: &[Vec<u8>], at: usize) -> Vec<Sharer> {
    let m = &CONTROLS[at];
    let mut found = Vec::new();
    for (other, others) in CONTROLS.iter().zip(keys) {
        let shared = SHARED.iter().any(|&(a, b)| (a, b) == (m.key, other.key) || (b, a) == (m.key, other.key));
        if other.key == m.key || shared {
            continue;
        }
        for &vk in others {
            if keys[at].iter().any(|&k| vk_matches(k, vk)) {
                found.push(Sharer { vk, control: other, clash: read_in(m) & read_in(other) != 0 });
            }
        }
    }
    found.sort_by_key(|s| !s.clash);
    found
}

/// Whether a key of `CONTROLS[at]` clashes with another control's.
pub(super) fn clashes(keys: &[Vec<u8>], at: usize) -> bool {
    sharers(keys, at).first().is_some_and(|s| s.clash)
}

/// The version of `controls.ini` this table reads, in its `format` line.
/// Format 2 put every key by name; Format 3 adds shared `ui_*` buttons and
/// treats omitted lines as inheriting while explicit `none` disables a context.
pub(super) const FORMAT: &str = "3";

/// Names that bound keys in files without a `format` line only.
pub(super) const EARLIER_NAMES: [&str; 4] = ["confirm", "cancel", "pause", "map"];

/// `melee` was another name for `jump` then, read when no other was there.
const EARLIER_JUMP: &str = "melee";

/// The default of `key` in a file without a `format` line, where it differs.
fn earlier_default(key: &str) -> Option<&'static str> {
    Some(match key {
        "sprint" => "Shift",
        "confirm" => "Enter",
        "reload" => "R",
        "cancel" => "Backspace",
        "menu" => "Esc",
        "pause" => "P",
        "map" => "M",
        "weapon_wheel" => "Tab",
        "cover" => "Q",
        "look_behind" => "C",
        "shoot_key" => "X",
        "aim_key" => "Z",
        "dpad_up" => "Up",
        "dpad_down" => "Down",
        "dpad_left" => "Left",
        "dpad_right" => "Right",
        _ => return None,
    })
}

/// What a file without a `format` line has to say to keep doing what it did.
pub(super) struct Upgrade {
    /// The controls to set, with their keys.
    pub(super) set: Vec<(&'static str, String)>,
    /// The names to take out.
    pub(super) remove: Vec<&'static str>,
}

/// The [`Upgrade`] `entries` needs; `None` for a file already at [`FORMAT`].
pub(super) fn upgrade(entries: &HashMap<String, String>) -> Option<Upgrade> {
    let ver = entries.get("format").map(|s| s.trim()).unwrap_or("");
    if ver == FORMAT || ver.parse::<u32>().is_ok_and(|n| n > 3) {
        return None;
    }
    if ver == "2" {
        let mut remove = Vec::new();
        if entries.contains_key("pause_mouse") {
            remove.push("pause_mouse");
        }
        // In format 2, `none` did not block inheritance/base; remove redundant `none`
        // lines on inheritable controls whose built-in default is also `none`.
        for m in CONTROLS {
            if m.default_text == "none"
                && blocks_fallback_on_none(m.key)
                && entries.get(m.key).is_some_and(|v| named_keys(v).is_some_and(|k| k.is_empty()))
            {
                remove.push(m.key);
            }
        }
        return Some(Upgrade { set: Vec::new(), remove });
    }
    const BUTTONS: [&str; 21] = [
        "sprint", "confirm", "jump", "melee", "reload", "cancel", "enter_vehicle", "interact", "weapon_wheel", "cover",
        "crouch", "look_behind", "focus", "menu", "pause", "map", "view", "dpad_up", "dpad_down", "dpad_left", "dpad_right",
    ];
    const HELD: [&str; 6] = ["shoot_key", "aim_key", "walk", "left_stick_drag", "right_stick_drag", "right_stick_mouse"];
    const SLOTS: [&str; 8] = [
        "wheel_slot_1", "wheel_slot_2", "wheel_slot_3", "wheel_slot_4", "wheel_slot_5", "wheel_slot_6", "wheel_slot_7",
        "wheel_slot_8",
    ];
    /// A file that already names one of these was written for it.
    const DRIVING: [&str; 4] = ["drive_gas", "drive_brake", "steer_left", "steer_right"];
    let old = |key: &str| -> Vec<u8> {
        let aliases = meta(key).map_or(&[] as &[_], |m| m.aliases);
        let default = || named_keys(earlier_default(key).or_else(|| meta(key).map(|m| m.default_text))?);
        aliases
            .iter()
            .copied()
            .chain([key])
            .find_map(|name| entries.get(name).and_then(|text| named_keys(text)))
            .or_else(default)
            .unwrap_or_default()
    };
    let bound_in = |keys: &[&str], vk: u8| keys.iter().any(|key| old(key).contains(&vk));
    // A digit yielded to buttons and slots only, a mouse button to held keys too.
    let taken = |vk: u8| bound_in(&BUTTONS, vk) || bound_in(&SLOTS, vk) || (is_mouse_vk(vk) && bound_in(&HELD, vk));
    let with = |mut keys: Vec<u8>, more: &[u8]| {
        for &vk in more {
            if !keys.contains(&vk) {
                keys.push(vk);
            }
        }
        keys
    };
    let stood_in = |key: &str, names: &[&str]| {
        let free: Vec<u8> = names.iter().filter_map(|name| parse_vk(name)).filter(|&vk| !taken(vk)).collect();
        with(old(key), &free)
    };
    // The trigger's own mouse button worked unless the trigger was on another one.
    let trigger = |key: &str, button: u8| {
        let keys = old(key);
        if keys.iter().any(|&vk| is_mouse_vk(vk)) { keys } else { with(vec![button], &keys) }
    };
    let fire = old("drive_fire");
    let named_jump = ["x", "jump"].iter().any(|name| entries.contains_key(*name));
    let jump = if named_jump || !entries.contains_key(EARLIER_JUMP) { old("jump") } else { old(EARLIER_JUMP) };
    // The pedals took keyboard keys only.
    let pedal = |stick: &str, trigger: &str| {
        let keys: Vec<u8> = old(trigger).into_iter().filter(|vk| !fire.contains(vk) && !is_mouse_vk(*vk)).collect();
        with(old(stick), &keys)
    };
    let wanted = [
        ("sprint", with(old("sprint"), &old("confirm"))),
        ("jump", jump),
        ("reload", with(old("reload"), &old("cancel"))),
        ("menu", with(with(old("menu"), &old("pause")), &old("map"))),
        ("weapon_wheel", stood_in("weapon_wheel", &["Mouse4"])),
        ("cover", stood_in("cover", &["Mouse5"])),
        ("look_behind", stood_in("look_behind", &["Mouse3"])),
        ("dpad_up", stood_in("dpad_up", &["1"])),
        ("dpad_down", stood_in("dpad_down", &["2"])),
        ("dpad_left", stood_in("dpad_left", &["3", "WheelUp"])),
        ("dpad_right", stood_in("dpad_right", &["4", "WheelDown"])),
        ("shoot_key", trigger("shoot_key", 0x01)),
        ("aim_key", trigger("aim_key", 0x02)),
        ("drive_gas", pedal("move_up", "shoot_key")),
        ("drive_brake", pedal("move_down", "aim_key")),
        ("steer_left", old("move_left")),
        ("steer_right", old("move_right")),
    ];
    Some(Upgrade {
        set: wanted
            .into_iter()
            .filter(|(key, _)| !(DRIVING.contains(key) && entries.contains_key(*key)))
            .filter(|(key, vks)| keys_of(entries, key) != *vks)
            .map(|(key, vks)| (key, keys_text(&vks)))
            .collect(),
        remove: EARLIER_NAMES.into_iter().chain([EARLIER_JUMP]).filter(|name| entries.contains_key(*name)).collect(),
    })
}

/// A set of keys the settings can switch between.
///
/// `Modern` is the built-in layout (a file without binding keys). `Enhanced`
/// adds the keys of menus, the phone, the map, prompts, focusing, swimming,
/// the weapon wheel, the vehicle menu, aircraft, arcade games and the zoom,
/// and puts the weapon slots on 1 to 4 and F1 to F4, which moves two hotkeys. `Classic` is the classic PC
/// action-game layout (`CLASSIC_PRESET`). `Custom` is whatever the file says,
/// and is what any single rebind, clear or hand-edit turns the profile into.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Profile {
    Modern,
    Enhanced,
    Classic,
    Custom,
}

impl Profile {
    pub(crate) const ALL: [Profile; 4] = [Profile::Modern, Profile::Enhanced, Profile::Classic, Profile::Custom];

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Profile::Modern => "modern",
            Profile::Enhanced => "enhanced",
            Profile::Classic => "classic",
            Profile::Custom => "custom",
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Profile::Modern => larp_core::i18n::lookup("look.keys_preset.modern").unwrap_or("Modern PC (default)"),
            Profile::Enhanced => "Enhanced PC",
            Profile::Classic => "Classic PC",
            Profile::Custom => "Custom",
        }
    }

    pub(super) fn parse(text: &str) -> Option<Profile> {
        match text.trim().to_ascii_lowercase().as_str() {
            "modern" | "default" => Some(Profile::Modern),
            "enhanced" => Some(Profile::Enhanced),
            "classic" => Some(Profile::Classic),
            "custom" => Some(Profile::Custom),
            _ => None,
        }
    }

    /// The `controls.ini` entries the profile sets (every binding key it does
    /// not list is unbound from the file, i.e. at the built-in default).
    pub(super) fn preset(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Profile::Enhanced => ENHANCED_PRESET,
            Profile::Classic => CLASSIC_PRESET,
            Profile::Modern | Profile::Custom => &[],
        }
    }
}

const ENHANCED_PRESET: &[(&str, &str)] = &[
    ("ui_select", "Mouse1, Enter"),
    ("ui_back", "Mouse2, Esc, Backspace"),
    ("ui_x", "Space"),
    ("ui_y", "F"),
    ("ui_prev", "Q"),
    ("ui_next", "E"),
    ("ui_up", "W, WheelUp, Up"),
    ("ui_down", "S, WheelDown, Down"),
    ("ui_left", "A, Left"),
    ("ui_right", "D, Right"),
    ("base_a", "E, Enter"),
    ("base_b", "R, Backspace"),
    ("base_x", "Space"),
    ("base_y", "F"),
    ("base_lb", "Tab"),
    ("base_rb", "Q"),
    ("base_lt", "Mouse2, Z"),
    ("base_rt", "Mouse1, X"),
    ("base_up", "WheelUp, Up"),
    ("base_down", "WheelDown, Down"),
    ("base_left", "Left"),
    ("base_right", "Right"),
    ("base_ls", "Ctrl"),
    ("base_rs", "C"),
    ("base_menu", "Esc, P"),
    ("base_view", "M"),
    ("sprint", "Shift"),
    ("crouch", "C"),
    ("look_behind", "Mouse3"),
    ("focus", "CapsLock, Mouse4"),
    ("dpad_up", "WheelUp, Up"),
    ("waink_it", "V"),
    ("dpad_down", "none"),
    ("vitals_toggle", "H"),
    ("dpad_left", "Left"),
    ("dpad_right", "Right"),
    ("view", "M"),
    ("menu", "Esc, P"),
    ("aim_zoom_in", "WheelUp"),
    ("aim_zoom_out", "WheelDown"),
    ("swim_down", "Ctrl"),
    ("quick_toggle", "Y"),
    ("quick_menu", "F"),
    ("partner_toggle", "T"),
    ("partner_swap", "Tab"),
    ("weapon_wheel", "none"),
    ("weapon_wheel_toggle", "Tab"),
    ("wheel_prev", "WheelUp"),
    ("wheel_next", "WheelDown"),
    ("wheel_category", "R"),
    ("wheel_a", "Enter"),
    ("wheel_b", "G"),
    ("wheel_slot_1", "1"),
    ("wheel_slot_2", "F1"),
    ("wheel_slot_3", "Grave"),
    ("wheel_slot_4", "5"),
    ("wheel_slot_5", "2"),
    ("wheel_slot_6", "3"),
    ("wheel_slot_7", "F2"),
    ("wheel_slot_8", "4"),
    ("radio_toggle", "LAlt"),
    ("radio_station_prev", "A, Q, Left"),
    ("radio_station_next", "D, E, Right"),
    ("drive_gas", "W"),
    ("drive_brake", "S"),
    ("lean_forward", "E"),
    ("lean_back", "LCtrl"),
    ("horn", "LShift"),
    ("headlights", "Q"),
    ("drive_x", "Z"),
    ("drive_cinematic", "B"),
    ("flight_throttle_up", "Shift"),
    ("flight_throttle_down", "Ctrl"),
    ("flight_yaw_left", "Q"),
    ("flight_yaw_right", "E"),
    ("flight_pitch_down", "W"),
    ("flight_pitch_up", "S"),
    ("flight_roll_left", "A"),
    ("flight_roll_right", "D"),
    ("flight_fire", "Mouse1"),
    ("flight_gear", "G"),
    ("flight_look", "Mouse2"),
    ("menu_side_prev", "WheelUp"),
    ("menu_side_next", "WheelDown"),
    ("menu_look", "Mouse3"),
    ("phone_side_prev", "WheelUp"),
    ("phone_side_next", "WheelDown"),
    ("map_side_menu", "Tab"),
    ("map_list_up", "Up"),
    ("map_list_down", "Down"),
    ("map_list_left", "Left"),
    ("map_list_right", "Right"),
    ("focus_a", "E"),
    ("prompt_lb", "E"),
    ("prompt_up", "WheelUp"),
    ("prompt_down", "WheelDown"),
    ("catch_photo", "Space"),
    ("arcade_pause", "Esc"),
    ("settings_menu", "F10"),
    ("perf_overlay", "F3, F11"),
];

/// Exact upstream (`2fea609`) format-2 Enhanced preset snapshot so unedited
/// upstream format-2 Enhanced configs upgrade cleanly to format 3 without turning Custom.
pub(super) const PREVIOUS_ENHANCED_FORMAT2: &[(&str, &str)] = &[
    ("base_a", "E, Enter"),
    ("base_b", "R, Backspace"),
    ("base_x", "Space"),
    ("base_y", "F"),
    ("base_lb", "Tab"),
    ("base_rb", "Q"),
    ("base_lt", "Mouse2, Z"),
    ("base_rt", "Mouse1, X"),
    ("base_up", "WheelUp, Up"),
    ("base_down", "WheelDown, Down"),
    ("base_left", "Left"),
    ("base_right", "Right"),
    ("base_ls", "Ctrl"),
    ("base_rs", "C"),
    ("base_menu", "Esc, P"),
    ("base_view", "V"),
    ("sprint", "Shift"),
    ("look_behind", "C"),
    ("focus", "NumMultiply"),
    ("dpad_up", "WheelUp, Up"),
    ("dpad_down", "WheelDown, Down"),
    ("dpad_left", "Left"),
    ("dpad_right", "Right"),
    ("menu", "Esc, P"),
    ("aim_zoom_in", "WheelUp"),
    ("aim_zoom_out", "WheelDown"),
    ("focus_main", "Mouse1"),
    ("focus_a", "E"),
    ("focus_b", "R"),
    ("focus_y", "F"),
    ("swim_up", "Space"),
    ("swim_down", "Ctrl"),
    ("quick_prev", "Q"),
    ("quick_next", "E"),
    ("quick_x", "Space"),
    ("quick_b", "R"),
    ("quick_menu", "F"),
    ("weapon_wheel", "none"),
    ("weapon_wheel_toggle", "Tab"),
    ("wheel_close", "Mouse2, Esc"),
    ("wheel_prev", "WheelUp"),
    ("wheel_next", "WheelDown"),
    ("wheel_item_prev", "Q"),
    ("wheel_item_next", "E"),
    ("wheel_category", "R"),
    ("wheel_select", "Mouse1"),
    ("wheel_b", "G"),
    ("wheel_x", "Space"),
    ("wheel_y", "F"),
    ("wheel_slot_1", "1"),
    ("wheel_slot_2", "2"),
    ("wheel_slot_3", "3"),
    ("wheel_slot_4", "4"),
    ("wheel_slot_5", "F1"),
    ("wheel_slot_6", "F2"),
    ("wheel_slot_7", "F3"),
    ("wheel_slot_8", "F4"),
    ("radio_toggle", "Mouse3"),
    ("radio_select", "Mouse1, Enter"),
    ("radio_prev", "W, WheelUp, Up"),
    ("radio_next", "S, WheelDown, Down"),
    ("radio_station_prev", "A, Q, Left"),
    ("radio_station_next", "D, E, Right"),
    ("radio_x", "Space"),
    ("radio_lt", "Comma"),
    ("radio_rt", "Period"),
    ("radio_close", "Mouse2, Esc, Backspace"),
    ("drive_gas", "W"),
    ("drive_brake", "S"),
    ("horn", "E"),
    ("headlights", "Q"),
    ("drive_x", "Z"),
    ("flight_throttle_up", "Shift"),
    ("flight_throttle_down", "Ctrl"),
    ("flight_yaw_left", "Q"),
    ("flight_yaw_right", "E"),
    ("flight_pitch_down", "W"),
    ("flight_pitch_up", "S"),
    ("flight_roll_left", "A"),
    ("flight_roll_right", "D"),
    ("flight_fire", "Mouse1, Space"),
    ("flight_gear", "G"),
    ("flight_look", "Mouse2"),
    ("menu_select", "Mouse1, Enter"),
    ("menu_back", "Mouse2, Esc, Backspace"),
    ("menu_tab_prev", "Q"),
    ("menu_tab_next", "E"),
    ("menu_up", "W, WheelUp, Up"),
    ("menu_down", "S, WheelDown, Down"),
    ("menu_left", "A, Left"),
    ("menu_right", "D, Right"),
    ("menu_side_prev", "WheelUp"),
    ("menu_side_next", "WheelDown"),
    ("menu_x", "Space"),
    ("menu_y", "F"),
    ("menu_look", "Mouse3"),
    ("phone_select", "Mouse1, Enter"),
    ("phone_back", "Mouse2, Esc, Backspace"),
    ("phone_left", "Left"),
    ("phone_right", "Right"),
    ("phone_up", "WheelUp, Up"),
    ("phone_down", "WheelDown, Down"),
    ("phone_side_prev", "WheelUp"),
    ("phone_side_next", "WheelDown"),
    ("phone_tab_prev", "Q"),
    ("phone_tab_next", "E"),
    ("phone_x", "Space"),
    ("phone_y", "F"),
    ("map_select", "Mouse1, Enter"),
    ("map_back", "Mouse2, Esc, Backspace"),
    ("map_tab_prev", "Q, Mouse4"),
    ("map_tab_next", "E, Mouse5"),
    ("map_side_menu", "Tab"),
    ("map_list_up", "Up"),
    ("map_list_down", "Down"),
    ("map_list_left", "Left"),
    ("map_list_right", "Right"),
    ("prompt_click", "Mouse1"),
    ("prompt_back", "Mouse2"),
    ("prompt_lb", "E"),
    ("prompt_left", "Q"),
    ("prompt_right", "E"),
    ("prompt_up", "WheelUp"),
    ("prompt_down", "WheelDown"),
    ("catch_photo", "Space"),
    ("arcade_a", "Mouse1, Enter"),
    ("arcade_b", "Mouse2, Esc, Backspace"),
    ("arcade_y", "R"),
    ("arcade_up", "W, Up"),
    ("arcade_down", "S, Down"),
    ("arcade_left", "A, Left"),
    ("arcade_right", "D, Right"),
    ("settings_menu", "F10"),
    ("perf_overlay", "F11"),
];

/// Classic PC layout mapped onto the title's Default pad scheme.
///
/// `controls.ini` names follow the Xbox pad buttons (`sprint` -> A, `jump` ->
/// X, `crouch` -> L3, `reload` -> B, `enter_vehicle` -> Y). This table binds
/// familiar classic PC keys to the ini names that emit the corresponding pad
/// actions (Shift runs/L3, Space jumps/A, Ctrl crouches/B, F/E interact/Y,
/// Q cover/RB, Tab loadout/LB, C look behind/R3, Mouse3/B melee/X, G horn,
/// Q radio/D-pad Left at the wheel, H headlights, plus puzzle drag and flight keys).
const CLASSIC_PRESET: &[(&str, &str)] = &[
    ("move_up", "W"),
    ("move_down", "S"),
    ("move_left", "A"),
    ("move_right", "D"),
    ("walk", "G"),
    // Space -> A (jump / climb; handbrake in a vehicle): the ini's `sprint`.
    ("sprint", "SPACE, ENTER"),
    // The ini's `jump` is X (melee in the title): Mouse3 / B.
    ("jump", "MOUSE3, B"),
    // Shift -> L3 (run). Not `sprint` (that is A).
    ("crouch", "SHIFT"),
    // Ctrl -> B (crouch / rest; headlights in a vehicle, superseded by headlights=H).
    ("reload", "CTRL, BACKSPACE"),
    // F / E -> Y (interact on foot, enter / exit vehicle).
    ("enter_vehicle", "F, E"),
    ("interact", "none"),
    ("weapon_wheel", "TAB"),
    ("cover", "Q"),
    ("look_behind", "C"),
    ("focus", "CAPSLOCK"),
    ("view", "V, M"),
    ("menu", "ESC, P"),
    ("dpad_up", "UP, T, 1"),
    ("dpad_down", "DOWN, 2"),
    ("dpad_left", "LEFT, 3, WHEELUP"),
    ("dpad_right", "RIGHT, 4, WHEELDOWN"),
    ("aim_key", "MOUSE2, Z"),
    ("shoot_key", "MOUSE1, X"),
    ("handbrake", "SPACE"),
    ("right_stick_mouse", "ALT"),
    ("horn", "G"),
    // Q in a vehicle -> D-pad Left (radio on foot; indicator / vehicle menu at the wheel).
    ("radio_wheel", "Q"),
    ("headlights", "H"),
    // Added after the profile shipped (see `PRESET_ADDITIONS`): puzzle drag
    // on the mouse's side buttons, and classic PC flight keys (pilot seat only).
    ("left_stick_drag", "MOUSE4"),
    ("right_stick_drag", "MOUSE5"),
    // W/S work the throttle, A/D the rudder. IJKL mirror the numpad pitch and roll
    // so the throttle and stick can be held together on any keyboard.
    ("flight_throttle_up", "W, NUMADD"),
    ("flight_throttle_down", "S, NUMSUBTRACT"),
    ("flight_yaw_left", "A, NUM7"),
    ("flight_yaw_right", "D, NUM9"),
    ("flight_pitch_down", "NUM8, I"),
    ("flight_pitch_up", "NUM5, K"),
    ("flight_roll_left", "NUM4, J"),
    ("flight_roll_right", "NUM6, L"),
    ("flight_fire", "SPACE, NUM0"),
    ("flight_gear", "G"),
];

pub(super) const PREVIOUS_CLASSIC_FLIGHT: &[(&str, &str)] = &[
    ("flight_throttle_up", "NUMADD"),
    ("flight_throttle_down", "NUMSUBTRACT"),
    ("flight_yaw_left", "Q, NUM7"),
    ("flight_yaw_right", "E, NUM9"),
    ("flight_pitch_down", "W, NUM8"),
    ("flight_pitch_up", "S, NUM5"),
    ("flight_roll_left", "A, NUM4"),
    ("flight_roll_right", "D, NUM6"),
];

/// Preset keys added after `profile = classic` files were already written. A
/// file that names the profile but not these keys is still that profile:
/// the missing keys take the preset's value (filled in at load, so the
/// Classic PC profile picks up new bindings without turning Custom).
pub(super) const PRESET_ADDITIONS: &[&str] = &[
    "left_stick_drag",
    "right_stick_drag",
    "flight_throttle_up",
    "flight_throttle_down",
    "flight_yaw_left",
    "flight_yaw_right",
    "flight_pitch_down",
    "flight_pitch_up",
    "flight_roll_left",
    "flight_roll_right",
    "flight_fire",
    "flight_gear",
];

#[cfg(test)]
mod tests {
    use super::*;

    fn preset(p: Profile) -> HashMap<String, String> {
        p.preset().iter().map(|&(k, v)| (k.to_owned(), v.to_owned())).collect()
    }

    #[test]
    fn every_control_is_listed_once_with_keys_that_parse() {
        for (i, m) in CONTROLS.iter().enumerate() {
            assert!(CONTROLS[..i].iter().all(|other| other.key != m.key), "{} twice", m.key);
            assert!(named_keys(m.default_text).is_some(), "{} = {}", m.key, m.default_text);
            assert!(m.label.len() <= 38, "{} is cut off in the menu", m.label);
        }
        for p in Profile::ALL {
            for &(key, text) in p.preset() {
                assert!(meta(key).is_some(), "{key} of {p:?}");
                let keys = named_keys(text).unwrap_or_else(|| panic!("{key} = {text}"));
                assert!(text == "none" || keys.len() == text.split(',').count(), "{key} = {text}");
            }
        }
    }

    #[test]
    fn the_table_keeps_each_group_together() {
        let groups: Vec<Group> = CONTROLS.iter().map(|m| m.group).collect();
        let mut runs = groups.clone();
        runs.dedup();
        assert_eq!(runs, Group::ALL);
    }

    #[test]
    fn look_controls_belong_to_aiming() {
        for key in ["look_up", "look_down", "look_left", "look_right"] {
            assert_eq!(meta(key).expect(key).group, Group::Aiming);
        }
    }

    #[test]
    fn no_preset_gives_a_key_two_jobs_in_one_situation() {
        for p in Profile::ALL {
            let entries = preset(p);
            let keys = all_keys(&entries);
            for (at, m) in CONTROLS.iter().enumerate() {
                let found: Vec<_> = sharers(&keys, at).iter().filter(|s| s.clash).map(|s| (vk_name(s.vk), s.control.key)).collect();
                assert!(found.is_empty(), "{p:?}: {} and {found:?}", m.key);
            }
        }
    }

    #[test]
    fn a_shared_key_conflicts_only_where_both_are_read() {
        let clashes = |entries: &HashMap<String, String>, key: &str| -> Vec<(u8, &str)> {
            sharers(&all_keys(entries), CONTROLS.iter().position(|m| m.key == key).unwrap())
                .iter()
                .filter(|s| s.clash)
                .map(|s| (s.vk, s.control.key))
                .collect()
        };
        let mut entries = preset(Profile::Enhanced);
        // E opens doors on foot and turns the page in a menu.
        assert!(clashes(&entries, "interact").is_empty());
        let at = CONTROLS.iter().position(|m| m.key == "interact").unwrap();
        assert!(sharers(&all_keys(&entries), at).iter().any(|s| s.control.key == "menu_tab_next"));
        entries.insert("jump".to_owned(), "E".to_owned());
        assert_eq!(clashes(&entries, "interact"), [(b'E', "jump")]);
        // App hotkeys are read everywhere.
        entries.insert("map_select".to_owned(), "F12".to_owned());
        assert_eq!(clashes(&entries, "screenshot"), [(0x7B, "map_select")]);
        // Left Shift is Shift.
        entries.insert("cover".to_owned(), "LShift".to_owned());
        assert!(clashes(&entries, "sprint").iter().any(|(_, key)| *key == "cover"));
        // Leaving the car, headlights, and cinematic camera are read at the wheel; reload and cover are on-foot only.
        entries.insert("horn".to_owned(), "F, B, Q".to_owned());
        assert_eq!(clashes(&entries, "horn"), [(b'F', "enter_vehicle"), (b'Q', "headlights"), (b'B', "drive_cinematic")]);
        // The radio menu comes before driving.
        assert_eq!(clashes(&entries, "radio_station_prev"), []);
        // The phone leaves walking its keys.
        entries.insert("phone_up".to_owned(), "W".to_owned());
        assert!(clashes(&entries, "move_up").iter().any(|(_, key)| *key == "phone_up"));
    }

    #[test]
    fn upgrade_leaves_future_format_versions_untouched() {
        let mut entries = HashMap::new();
        entries.insert("format".to_owned(), "4".to_owned());
        entries.insert("sprint".to_owned(), "Shift".to_owned());
        assert!(upgrade(&entries).is_none());
    }

    #[test]
    fn audited_overlapping_situations_flag_conflicts_without_false_positives() {
        let clashes = |entries: &HashMap<String, String>, key: &str| -> Vec<&str> {
            sharers(&all_keys(entries), CONTROLS.iter().position(|m| m.key == key).unwrap())
                .iter()
                .filter(|s| s.clash)
                .map(|s| s.control.key)
                .collect()
        };
        let mut entries = preset(Profile::Enhanced);
        entries.insert("dpad_left".to_owned(), "Q".to_owned());
        assert!(clashes(&entries, "dpad_left").contains(&"headlights"));
        assert!(clashes(&entries, "dpad_left").contains(&"flight_yaw_left"));

        let mut entries = preset(Profile::Enhanced);
        entries.insert("dpad_left".to_owned(), "Left".to_owned());
        entries.insert("radio_wheel".to_owned(), "Left".to_owned());
        assert!(!clashes(&entries, "dpad_left").contains(&"radio_wheel"));

        let mut entries = preset(Profile::Enhanced);
        entries.insert("weapon_wheel".to_owned(), "K".to_owned());
        entries.insert("wheel_category".to_owned(), "K".to_owned());
        assert!(clashes(&entries, "weapon_wheel").contains(&"wheel_category"));

        let mut entries = preset(Profile::Enhanced);
        entries.insert("radio_wheel".to_owned(), "K".to_owned());
        entries.insert("radio_x".to_owned(), "K".to_owned());
        assert!(clashes(&entries, "radio_wheel").contains(&"radio_x"));

        let mut entries = preset(Profile::Enhanced);
        entries.insert("partner_a".to_owned(), "T".to_owned());
        assert!(clashes(&entries, "partner_toggle").contains(&"partner_a"));

        let mut entries = preset(Profile::Enhanced);
        entries.insert("quick_b".to_owned(), "Y".to_owned());
        assert!(clashes(&entries, "quick_toggle").contains(&"quick_b"));

        let mut entries = preset(Profile::Enhanced);
        entries.insert("phone_side_prev".to_owned(), "W".to_owned());
        assert!(clashes(&entries, "phone_side_prev").contains(&"move_up"));
        assert!(clashes(&entries, "phone_side_prev").contains(&"drive_gas"));
        entries.insert("phone_side_prev".to_owned(), "Enter".to_owned());
        entries.insert("phone_select".to_owned(), "Enter".to_owned());
        assert!(clashes(&entries, "phone_side_prev").contains(&"phone_select"));

        let mut entries = preset(Profile::Enhanced);
        entries.insert("menu_side_prev".to_owned(), "Enter".to_owned());
        entries.insert("menu_select".to_owned(), "Enter".to_owned());
        assert!(clashes(&entries, "menu_side_prev").contains(&"menu_select"));
    }
}
