//! Aile's gameplay action catalog. Entries stay unavailable until the title
//! integration supplies the corresponding verified capability.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tab {
    Player,
    Vehicles,
    Weapons,
    World,
    Teleport,
    Characters,
    Missions,
    Adult,
}

impl Tab {
    pub(super) const ALL: [Self; 8] = [
        Self::Player, Self::Vehicles, Self::Weapons, Self::World, Self::Teleport,
        Self::Characters, Self::Missions, Self::Adult,
    ];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Player => "Player",
            Self::Vehicles => "Vehicle Spawner",
            Self::Weapons => "Weapons",
            Self::World => "World",
            Self::Teleport => "Teleport",
            Self::Characters => "Characters",
            Self::Missions => "Missions",
            Self::Adult => "NSFW",
        }
    }

    pub(super) fn reason(self) -> &'static str {
        match self {
            Self::Player => "Requires a native script-thread invoker or .asi trainer in mods\\.",
            Self::Vehicles => "Requires a native script-thread invoker or .asi trainer in mods\\.",
            Self::Weapons => "Requires a native script-thread invoker or .asi trainer in mods\\.",
            Self::World => "Time of day, Freeze clock, and Reset are live; weather and traffic need a script invoker.",
            Self::Teleport => "Requires a native script-thread invoker or .asi trainer in mods\\.",
            Self::Characters => "Requires a native script-thread invoker or .asi trainer in mods\\.",
            Self::Missions => "Requires a native script-thread invoker or .asi trainer in mods\\.",
            Self::Adult => "Requires a native script-thread invoker and compatible appearance pack.",
        }
    }

    pub(super) fn actions(self) -> &'static [Entry] {
            const PLAYER: &[Entry] = &[
                Entry::new("player.health", "Restore health"),
                Entry::new("player.armor", "Restore armor"),
                Entry::new("player.regenerate", "Heal over time"),
                Entry::new("player.invulnerability", "Invulnerability"),
                Entry::new("player.wanted.clear", "Clear wanted level"),
                Entry::new("player.stamina", "Unlimited stamina"),
                Entry::new("player.speed", "Movement speed"),
                Entry::new("player.reset", "Reset player modifiers"),
            ];
            const VEHICLES: &[Entry] = &[
                Entry::new("vehicle.catalog", "Browse vehicles by name or class"),
                Entry::new("vehicle.preview", "Preview vehicle"),
                Entry::new("vehicle.spawn.nearby", "Spawn nearby"),
                Entry::new("vehicle.spawn.driver", "Spawn in driver’s seat"),
                Entry::new("vehicle.repair", "Repair vehicle"),
                Entry::new("vehicle.clean", "Clean vehicle"),
                Entry::new("vehicle.recolor", "Recolor vehicle"),
                Entry::new("vehicle.flip", "Flip upright"),
                Entry::new("vehicle.cleanup", "Remove menu-spawned vehicles"),
            ];
            const WEAPONS: &[Entry] = &[
                Entry::new("weapon.catalog", "Browse weapons"),
                Entry::new("weapon.equip", "Equip weapon"),
                Entry::new("weapon.remove", "Remove weapon"),
                Entry::new("weapon.ammo.refill", "Refill ammo"),
                Entry::new("weapon.ammo.unlimited", "Unlimited ammo"),
                Entry::new("weapon.attachments", "Weapon attachments"),
                Entry::new("weapon.restore", "Restore original loadout"),
            ];
            const WORLD: &[Entry] = &[
                Entry::new("world.time", "Set time of day"),
                Entry::new("world.freeze", "Freeze clock"),
                Entry::new("world.weather", "Change weather"),
                Entry::new("world.traffic", "Traffic density"),
                Entry::new("world.pedestrians", "Pedestrian density"),
                Entry::new("world.response", "Wanted response"),
                Entry::new("world.hud", "Gameplay HUD visibility"),
                Entry::new("world.reset", "Reset world overrides"),
            ];
            const TELEPORT: &[Entry] = &[
                Entry::new("teleport.waypoint", "Teleport to waypoint"),
                Entry::new("teleport.locations", "Browse named locations"),
                Entry::new("teleport.saved", "Go to saved position"),
                Entry::new("teleport.save", "Save current position"),
                Entry::new("teleport.return", "Return to previous location"),
            ];
            const CHARACTERS: &[Entry] = &[
                Entry::new("character.preview", "Preview character"),
                Entry::new("character.spawn", "Spawn supported character"),
                Entry::new("character.outfit", "Choose outfit"),
                Entry::new("character.animate", "Play animation"),
                Entry::new("character.cleanup", "Remove menu-spawned characters"),
                Entry::new("character.restore", "Restore original appearance"),
            ];
            const MISSIONS: &[Entry] = &[
                Entry::new("mission.state", "View mission state"),
                Entry::new("mission.checkpoint", "Restart current checkpoint"),
                Entry::new("mission.replay", "Replay a supported mission"),
            ];
            const ADULT: &[Entry] = &[
                Entry::new("adult.character", "Choose confirmed adult character"),
                Entry::new("adult.outfit.remove", "Remove outfit"),
                Entry::new("adult.clothing", "Manage clothing slots"),
                Entry::new("adult.packs", "Browse and preview 18+ packs"),
                Entry::new("adult.dance.remove", "Private Dance · Remove outfit"),
                Entry::new("adult.dance.restore", "Private Dance · Restore outfit"),
                Entry::new("adult.restore", "Restore original appearance"),
            ];
        match self {
            Self::Player => PLAYER,
            Self::Vehicles => VEHICLES,
            Self::Weapons => WEAPONS,
            Self::World => WORLD,
            Self::Teleport => TELEPORT,
            Self::Characters => CHARACTERS,
            Self::Missions => MISSIONS,
            Self::Adult => ADULT,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Entry {
    pub(super) id: &'static str,
    pub(super) label: &'static str,
}

impl Entry {
    const fn new(id: &'static str, label: &'static str) -> Self { Self { id, label } }
}
