//! Phase 116: the generated modding reference (`docs/modding/reference/*.md`).
//!
//! Every page is rendered from tables in this module plus the engine's own tables
//! (`VictoryCondition::ALL`, `BuffAffect::ALL`, `challenge::CATEGORIES`, `game_mode::UNIT_TOKENS`,
//! the `--help` text [`crate::USAGE`], …). The tests keep the tables honest:
//!
//! * every example line is fed to the real parser (missions, mode files, `mod_info.lua`,
//!   blueprints / buffs),
//! * the keywords the parsers match on (scanned from their source) and the documented keywords
//!   must be the same sets, and every blueprint key the engine reads is either a documented farust
//!   key or on the FA list (so a new keyword in the code fails a test until it is documented),
//! * the committed pages equal [`render_all`] (`farust modding-ref --write` regenerates them).

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// One DSL keyword: `key` (the first word the parser matches), `syntax`, `doc`, an `example` line
/// that parses, and `ctx` (lines a test puts before the example so it parses on its own; not shown).
pub struct Entry {
    pub key: &'static str,
    pub syntax: &'static str,
    pub doc: &'static str,
    pub example: &'static str,
    #[cfg_attr(not(test), allow(dead_code))]
    pub ctx: &'static str,
}

const fn e(key: &'static str, syntax: &'static str, doc: &'static str, example: &'static str) -> Entry {
    Entry { key, syntax, doc, example, ctx: "" }
}

const fn ec(
    key: &'static str,
    syntax: &'static str,
    doc: &'static str,
    example: &'static str,
    ctx: &'static str,
) -> Entry {
    Entry { key, syntax, doc, example, ctx }
}

// ---------------------------------------------------------------------------------------------
// Mission DSL
// ---------------------------------------------------------------------------------------------

/// Top-level statements of a `*.farust-mission` file (`Mission::parse`).
pub const MISSION_STATEMENTS: &[Entry] = &[
    e("mission", "mission \"NAME\"", "Display name of the mission (default `Untitled`).", "mission \"Hold the Line\""),
    e(
        "map",
        "map MAP_ID",
        "Map folder id: a stock FA map (`farust maps`), a map shipped in an enabled mod's `maps/`, or a user map.",
        "map SCMP_009",
    ),
    e(
        "victory",
        "victory VICTORY",
        "Engine victory condition on top of the script (values below). Scripted missions usually use `sandbox` and decide the result with `win` / `lose`.",
        "victory sandbox",
    ),
    e(
        "army",
        "army N [faction KEY] [team T] [human | ai DIFFICULTY | ai none] [personality P] [at X,Z|MARKER] [no_acu]",
        "Declares army slot N (0–7). Defaults: faction `uef`, `ai normal`, the map's `ARMY_<N+1>` start. `ai none` = scripted army that only obeys the script; `no_acu` starts without a Commander. Faction keys include mod factions.",
        "army 2 faction aeon team 2 ai hard personality rush at 400,400",
    ),
    e(
        "start",
        "start A TYPE xN at X,Z|MARKER [hp PCT%] [attack|move|patrol X,Z|MARKER]",
        "Units / structures placed before tick 0 (count 1–200, optional starting health and first order).",
        "start 1 URL0106 x4 at 380,380 hp 50% patrol 300,300",
    ),
    e(
        "wave",
        "wave ID TYPE xN [TYPE xN ...]",
        "A wave template for base managers (`base … waves`, `guard`).",
        "wave raid UAL0201 x4 UAA0203 x2",
    ),
    ec(
        "base",
        "base ID army A area AREA|X0,Z0,X1,Z1 [engineers TYPE xN] [income M[,E]] [rebuild m:ss] [build P%] [guard WAVE]  |  base ID waves W[,W] every m:ss [from m:ss] [until m:ss] [attack X,Z|MARKER|player] [factory TYPE] [difficulty [OP] D]",
        "Campaign AI base manager: keeps the army's structures inside the area rebuilt, keeps engineers alive, adds income / build rate, and (second form, after the declaration) sends waves of the listed templates. Difficulty scales waves, income and rebuild delay.",
        "base north waves raid every 1:30 from 0:45 attack player difficulty >= normal",
        "wave raid UAL0201 x4\nbase north army 1 area 300,300,500,500 engineers UAL0105 x2 income 6 rebuild 0:30 build 200% guard raid",
    ),
    e(
        "objective",
        "objective ID primary|secondary \"TEXT\" [at X,Z|MARKER | area AREA|X0,Z0,X1,Z1]",
        "Declares an objective (shown in the HUD; the marker on the minimap). Inside a `during` block it is revealed when that phase begins. Complete / fail it with the `objective` action.",
        "objective hold primary \"Defend the base for 10 minutes\" at 120,120",
    ),
    e(
        "coop",
        "coop N [FACTION ...]",
        "Co-op operation for N (1–4) players; partner factions in order. Enemy waves and spawns scale with the partners.",
        "coop 2 uef aeon",
    ),
    e("coop_start", "coop_start X,Z|MARKER", "Start position of the next co-op partner.", "coop_start 140,120"),
    e("par", "par m:ss", "Par time for the Swift medal of a campaign operation.", "par 25:00"),
    ec(
        "challenge",
        "challenge ID CATEGORY",
        "Makes the mission a challenge (`farust challenge list`). ID: lower-case letters, digits and `_`. Needs `score` and all three `medal` lines.",
        "challenge hold_line defence",
        "score time\nmedal bronze 30:00\nmedal silver 20:00\nmedal gold 10:00",
    ),
    ec(
        "score",
        "score METRIC",
        "What a challenge is scored on (values below); `time` and `lost` are lower-is-better.",
        "score time",
        "challenge c1 micro\nmedal bronze 30:00\nmedal silver 20:00\nmedal gold 10:00",
    ),
    ec(
        "medal",
        "medal bronze|silver|gold N|m:ss",
        "Medal threshold (a number, or `m:ss` for `score time`); the three must be ordered.",
        "medal gold 10:00",
        "challenge c1 micro\nscore time\nmedal bronze 30:00\nmedal silver 20:00",
    ),
    e(
        "difficulty",
        "difficulty easy|normal|hard",
        "Default mission difficulty (the menu / `--difficulty` override it); tested by the `difficulty` condition.",
        "difficulty hard",
    ),
    e(
        "briefing",
        "briefing \"TEXT\" [voice CUE]",
        "A briefing line (several lines allowed), optionally voiced.",
        "briefing \"Commander, hold this valley.\" voice ops_brief_1",
    ),
    e(
        "debrief",
        "debrief victory|defeat \"TEXT\" [voice CUE]",
        "Text shown after a win / loss.",
        "debrief victory \"The valley is ours.\"",
    ),
    e(
        "phase",
        "phase ID \"TITLE\" [area AREA|X0,Z0,X1,Z1|full]",
        "Declares a mission phase; the first one is active at tick 0. A phase's `area` limits the playable area while it is current (player / AI orders clamp into it).",
        "phase p2 \"Push north\" area 0,0,512,256",
    ),
    ec(
        "during",
        "during PHASE_ID | during all",
        "Scopes the following `when` / `objective` / `base` lines to a phase: their `at` / `every` times count from the phase start, and they only run while it is current. `during all` ends the scope.",
        "during p2",
        "phase p2 \"Two\"",
    ),
    e(
        "when",
        "when CONDITION [and CONDITION ...] do ACTION [; ACTION ...]",
        "A trigger: when the condition becomes true, the actions run once (an `every` condition fires repeatedly). Conditions and actions are listed below.",
        "when at 10:00 do objective hold complete; win 0",
    ),
];

/// Trigger conditions (`parse_cond`): `key` is the first word.
pub const MISSION_CONDITIONS: &[Entry] = &[
    e("at", "at m:ss", "Once, at that time (from the phase start inside `during`).", "at 2:30"),
    e(
        "every",
        "every m:ss [from m:ss] [until m:ss]",
        "Repeatedly, every period, optionally only from / until a time.",
        "every 1:30 from 1:00 until 8:30",
    ),
    e("dead", "dead commander A", "Army A's Commander is dead.", "dead commander 0"),
    e("no", "no units A", "Army A has no units left.", "no units 1"),
    e("all", "all primary complete", "Every primary objective is complete.", "all primary complete"),
    e(
        "count",
        "count A TYPE|structures|experimental|any [in X,Z|MARKER rR | in area AREA|X0,Z0,X1,Z1] OP N",
        "Number of army A's units of a blueprint id / class, on the whole map or inside a circle or area, compared with N (`OP`: `<` `<=` `>` `>=` `==`).",
        "count 1 structures in area 300,300,500,500 == 0",
    ),
    e(
        "objective",
        "objective ID complete|failed|active",
        "State of an objective (`active` = neither complete nor failed yet).",
        "objective hold active",
    ),
    e("phase", "phase ID", "That phase is the current one.", "phase p2"),
    e(
        "difficulty",
        "difficulty [OP] easy|normal|hard",
        "Mission difficulty test (default `==`).",
        "difficulty >= normal",
    ),
    e(
        "income",
        "income A mass|energy OP N",
        "Army A's income per second (read-only statistic).",
        "income 0 mass >= 20",
    ),
    e("stored", "stored A mass|energy OP N", "Army A's stored resources.", "stored 0 energy > 5000"),
    e("kills", "kills A OP N", "Units army A has destroyed.", "kills 0 >= 25"),
    e("lost", "lost A OP N", "Units army A has lost.", "lost 0 < 10"),
    e("built", "built A OP N", "Units army A has built.", "built 0 >= 40"),
];

/// Trigger actions (`parse_action`), separated by `;`.
pub const MISSION_ACTIONS: &[Entry] = &[
    e(
        "say",
        "say \"TEXT\" [voice CUE]",
        "A transmission line in the HUD (render-side only, never affects the sim), optionally voiced.",
        "say \"Commander, hold this position.\" voice ops_hold",
    ),
    e(
        "spawn",
        "spawn A TYPE xN at X,Z|MARKER [attack|move|patrol X,Z|MARKER]",
        "Spawns units for army A now (count 1–200), optionally with an order.",
        "spawn 1 URL0106 x4 at 400,400 attack 150,150",
    ),
    e(
        "reinforce",
        "reinforce A TYPE xN at X,Z|MARKER [attack|move|patrol X,Z|MARKER] in m:ss",
        "Like `spawn`, after a delay.",
        "reinforce 0 UEL0201 x6 at 20,20 move 120,120 in 0:45",
    ),
    e(
        "order",
        "order A TYPE|any|experimental attack|move|patrol X,Z|MARKER",
        "Re-tasks army A's existing mobile units (Commanders excluded).",
        "order 1 any attack 120,120",
    ),
    e("phase", "phase ID", "Switches to that phase (from the next tick).", "phase p2"),
    e(
        "area",
        "area AREA|X0,Z0,X1,Z1|full",
        "Sets the playable area (map expansion); `full` = the whole map.",
        "area full",
    ),
    e("nis", "nis m:ss", "Letterboxed cinematic of that length (render-side input lock).", "nis 0:08"),
    e(
        "camera",
        "camera X,Z|MARKER [zoom D] [over m:ss]  |  camera hold m:ss",
        "Moves the player camera (timed moves queue after each other); `camera hold` keeps it still for a beat.",
        "camera 120,120 zoom 90 over 0:04",
    ),
    e("objective", "objective ID complete|fail", "Completes or fails a declared objective.", "objective hold complete"),
    e("defeat", "defeat A", "Removes army A from the game (stage clean-up).", "defeat 2"),
    e("win", "win A", "Army A (and its team) wins — only once every primary objective is complete.", "win 0"),
    e("lose", "lose A", "Army A loses.", "lose 0"),
];

// ---------------------------------------------------------------------------------------------
// Game-mode files
// ---------------------------------------------------------------------------------------------

/// Statements of a `*.farust-mode` file (`GameMode::parse`).
pub const MODE_STATEMENTS: &[Entry] = &[
    e(
        "mode",
        "mode ID \"NAME\"",
        "Required, first. ID: `a-z 0-9 _ -`, at most 32 characters; ids already taken (built-ins, earlier mods) are skipped with a warning.",
        "mode koth_small \"Small Hill\"",
    ),
    e("describe", "describe \"TOOLTIP\"", "Lobby tooltip text.", "describe \"Hold the centre.\""),
    e(
        "victory",
        "victory VICTORY",
        "Engine victory condition that also applies (default `assassination`).",
        "victory supremacy",
    ),
    ec(
        "hill",
        "hill center|X,Z|MARKER radius R",
        "King of the hill: the hill (radius 5–500). Repeat the line for several hills (every hill scores its holder at once unless `hill_rotate` is set). Every second, the live non-air, non-structure units inside count per team; a team alone on it scores.",
        "hill center radius 40",
        "hill_target 300",
    ),
    ec(
        "hill_rotate",
        "hill_rotate m:ss",
        "With several hills, only one scores at a time, advancing round-robin every period.",
        "hill_rotate 2:00",
        "hill center radius 40\nhill 200,200 radius 30\nhill_target 300",
    ),
    ec(
        "hill_points",
        "hill_points P",
        "Points per second for holding the hill (1–1000, default 1).",
        "hill_points 2",
        "hill center radius 40\nhill_target 300",
    ),
    ec("hill_target", "hill_target N", "First team to N points wins.", "hill_target 300", "hill center radius 40"),
    ec(
        "time_limit",
        "time_limit m:ss",
        "At this time the team with most hill points wins (a tie is a draw). A hill needs `hill_target` and/or `time_limit`.",
        "time_limit 25:00",
        "hill center radius 40",
    ),
    ec(
        "players",
        "players allied",
        "Survival: every player is put on one team.",
        "players allied",
        "wave_army \"Wave Forces\" faction cybran\nwave 2:00 tank x2\nsurvive waves",
    ),
    ec(
        "wave_army",
        "wave_army \"NAME\" faction KEY",
        "Survival: the scripted army that sends the waves (name 1–32 characters, any faction key).",
        "wave_army \"Wave Forces\" faction cybran",
        "wave 2:00 tank x2\nsurvive waves",
    ),
    ec(
        "spawn",
        "spawn edges | spawn X,Z|MARKER",
        "Survival: where waves enter — `edges` (corners / edge midpoints far from players, the default) or one or more explicit places (not mixed).",
        "spawn 256,20",
        "wave_army \"W\" faction cybran\nwave 2:00 tank x2\nsurvive waves",
    ),
    ec(
        "per_player",
        "per_player",
        "Survival: every wave count is multiplied by the number of players.",
        "per_player",
        "wave_army \"W\" faction cybran\nwave 2:00 tank x2\nsurvive waves",
    ),
    ec(
        "wave",
        "wave m:ss TOKEN xN [TOKEN xN ...]",
        "Survival: a wave at that time (in time order, at most 200). Tokens resolve against the wave army's faction (list below, falling back to a lower tier) or are a literal blueprint id.",
        "wave 5:00 tank x3 scout x1",
        "wave_army \"W\" faction cybran\nsurvive waves",
    ),
    ec(
        "survive",
        "survive waves | survive m:ss",
        "Survival win rule: every wave spawned and destroyed, and/or holding out until the time.",
        "survive 25:00",
        "wave_army \"W\" faction cybran\nwave 2:00 tank x2",
    ),
];

// ---------------------------------------------------------------------------------------------
// Mod manifest
// ---------------------------------------------------------------------------------------------

/// A documented field: `key`, value type / default, meaning.
pub struct Field {
    pub key: &'static str,
    pub value: &'static str,
    pub doc: &'static str,
}

const fn f(key: &'static str, value: &'static str, doc: &'static str) -> Field {
    Field { key, value, doc }
}

/// `mod_info.lua` assignments the engine reads (`mods::parse_mod_info_full`,
/// `mod_index::declared`). No Lua runs: each `key = value` line is read as text.
pub const MOD_INFO_FIELDS: &[Field] = &[
    f("name", "string; default: the folder name", "Display name (mod manager, lobby, `farust mods`)."),
    f(
        "uid",
        "string; default: the name",
        "Stable identity. The mod index wants `a-z 0-9 . _ -` (1–64 characters); dependencies, `settings.ini` `mods=` and the lobby refer to it.",
    ),
    f(
        "version",
        "`1`, `1.2` or `1.2.3`; default `1`",
        "Semantic version (missing parts are 0). The index keeps every published version.",
    ),
    f("author", "string", "Shown in the mod manager and the index."),
    f("description", "string", "Shown in the mod manager and the index."),
    f(
        "dependencies",
        "`{ \"uid REQ\", .. }`",
        "Mods that must be enabled before this one, with an optional version requirement (`^1.2`, `>=1.0, <2`, `~1.4`, `=1.2.3`, `*`). FA's `requires` is read the same way.",
    ),
    f("requires", "`{ \"uid REQ\", .. }`", "Alias of `dependencies` (FA name)."),
    f(
        "conflicts",
        "`{ \"uid [REQ]\", .. }`",
        "Mods (optionally only some versions) that must not be enabled together with this one.",
    ),
];

/// `package.toml` keys of a farust content package (`content_pack::parse_manifest`), used by
/// mods that ship original art / audio (faction mods).
pub const PACKAGE_TOML_FIELDS: &[Field] = &[
    f("[package] name", "string", "Package name."),
    f("[package] uid", "string", "Must equal `mod_info.lua`'s `uid`."),
    f("[package] version", "string", "Must equal `mod_info.lua`'s `version`."),
    f("[package] licence", "SPDX id", "Licence of every shipped file (allowed values below)."),
    f("[package] attribution", "string", "Credit line required by the licence."),
    f("[package] description", "string", "Free text."),
    f("[package] engine", "version requirement; default `*`", "farust versions the package is made for."),
    f("[files]", "`\"path\" = \"<sha256>\"`", "Every shipped file and its hash; written by `farust asset pack DIR`."),
];

/// `CREDITS.toml` `[[asset]]` entries (`content_pack::verify_package`): every shipped file
/// except `mod_info.lua`, `CREDITS.toml`, `LICENSE*` and top-level `*.md` must match a `paths` glob.
pub const CREDITS_FIELDS: &[Field] = &[
    f("paths", "`[\"glob\", ..]`, required", "Files this entry credits (`*` within a folder, `**` across folders)."),
    f("title", "string, required", "What the files are."),
    f("authors", "`[\"name\", ..]`, at least one", "Who made them."),
    f("licence", "SPDX id, required", "Licence of these files (allowed values below)."),
    f("original", "bool, required", "`false` (adapted from someone else's work) needs `[[asset.sources]]` entries."),
    f("ai_assisted", "bool, required", "`true` needs `notes` naming the tool and how it was used."),
    f("notes", "string", "Free text; required when `ai_assisted = true`."),
];

/// Folders and files the engine reads inside a mod directory.
pub const MOD_LAYOUT: &[Field] = &[
    f(
        "mod_info.lua",
        "file",
        "Identity and dependencies (fields above). Optional; without it the folder name is the name and uid.",
    ),
    f(
        "units/**/*.bp",
        "`UnitBlueprint { .. }`",
        "New or changed units. Id = `BlueprintId`, else the file name without `_unit.bp` / `.bp`. `Merge = true` deep-merges into an existing unit; otherwise the id is replaced or added.",
    ),
    f("units/**/*.bp", "`BuffBlueprint { .. }`", "Named buffs (one per file) for enhancements and auras."),
    f("factions/**/*.bp", "`FactionBlueprint { .. }`", "A whole faction (see the faction kit)."),
    f("modes/*.farust-mode", "mode file", "Game modes listed in the lobby / `farust modes` (≤ 64 KiB each)."),
    f(
        "missions/*.farust-mission",
        "mission file",
        "Custom missions; with a `challenge` line also challenges (`farust challenge list`).",
    ),
    f(
        "maps/<ID>/",
        "FA map folder",
        "`<ID>_scenario.lua`, `<ID>.scmap`, `<ID>_save.lua`, `<ID>_script.lua`; listed with the stock maps (`farust maps`) and streamed to peers in a lobby.",
    ),
    f("loc/<LANG>/strings.lua", "FA loc table", "Unit names / tooltips (`<id>_name`, `<id>_desc`, `<id>_help`)."),
    f(
        "package.toml, CREDITS.toml, LICENSE-*.txt",
        "content package",
        "Only for mods that ship art / audio (`farust asset pack|check|bundle`).",
    ),
];

// ---------------------------------------------------------------------------------------------
// Blueprint extensions
// ---------------------------------------------------------------------------------------------

/// A farust blueprint key: dotted `path` (the last segment is the key itself), value, where it
/// is read (`reader` = source file, checked by a test) and meaning.
pub struct BpKey {
    pub path: &'static str,
    pub value: &'static str,
    #[cfg_attr(not(test), allow(dead_code))]
    pub reader: &'static str,
    pub doc: &'static str,
}

const fn k(path: &'static str, value: &'static str, reader: &'static str, doc: &'static str) -> BpKey {
    BpKey { path, value, reader, doc }
}

/// Section title + keys. Paths are relative to `UnitBlueprint` unless they start with an upper
/// block name (`Enhancements.<Name>`, `Weapon[]`, …).
pub const BP_EXTENSIONS: &[(&str, &[BpKey])] = &[
    (
        "Mod merge keys",
        &[
            k(
                "Merge",
                "bool",
                "mods.rs",
                "`true`: deep-merge this file into the existing blueprint of the same id (tables recurse, scalars replace, `Weapon` entries merge by index). Merging into an unknown id is an error.",
            ),
            k("BlueprintId", "string", "mods.rs", "Explicit blueprint id (else the file name)."),
            k("AddCategories", "`{ 'CAT', .. }`", "blueprint.rs", "With `Merge`: categories to add."),
            k("DelCategories", "`{ 'CAT', .. }`", "blueprint.rs", "With `Merge`: categories to remove."),
        ],
    ),
    (
        "Presentation",
        &[
            k(
                "Display.ContentUnit",
                "string",
                "skirmish.rs",
                "Art id of a content-package unit (mesh, textures, icon imported with `farust asset import`).",
            ),
            k(
                "Display.IdleLife",
                "idle-life table",
                "skirmish.rs",
                "Presentation-only idle motion and ambient effects (Phase 179): bone rotators and sliders, the art's idle / open / loop clips and particle effects, drawn while the unit is finished; `When = 'Active'` items stop while it is paused, unpowered, intel- or shield-off or stunned, `When = 'Stopped'` items while it moves. Never read by the simulation. Schema: [Living structures](../idle-life.md).",
            ),
        ],
    ),
    (
        "Abilities (Phase 89)",
        &[
            k(
                "Aura",
                "aura table",
                "abilities.rs",
                "A periodic area buff around the unit (or around an enhanced unit, on an enhancement). Fields: see the ability reference.",
            ),
            k("Auras", "`{ {aura}, .. }`", "abilities.rs", "Several auras."),
            k(
                "Economy.TeleportMaxRange",
                "world units; default 0 = anywhere",
                "abilities.rs",
                "Maximum teleport distance (FA has none).",
            ),
            k(
                "Weapon[].ProjectileEconomy",
                "`{ BuildCostMass, BuildCostEnergy, BuildTime }`",
                "abilities.rs",
                "Cost of one missile of a `ManualFire` launcher (else the projectile blueprint's `Economy`, else FA's tactical missile 180 / 3600 / 300).",
            ),
            k(
                "Enhancements.<Name>.MaintenanceActive",
                "bool",
                "skirmish.rs",
                "Charge `MaintenanceConsumptionPerSecondEnergy` while installed even without a shield / stealth / cloak / field.",
            ),
            k(
                "BuffBlueprint.Affects.<Affect>.Weapons",
                "`{ 'Label', .. }` or `'Label'`",
                "abilities.rs",
                "Limit a weapon affect (`Damage`, `DamageRadius`, `MaxRadius`, `RateOfFire`) to these weapon labels (FA applies it to every weapon).",
            ),
        ],
    ),
    (
        "Faction layers: root network, biomass, mutation (Phase 124)",
        &[
            k(
                "FactionLayers.RootReach",
                "world units",
                "layers.rs",
                "Root source: reach of the root network around the unit (structures may only be started on the network).",
            ),
            k(
                "FactionLayers.RootMobile",
                "bool",
                "layers.rs",
                "A mobile root source that carries its full reach (commander, engineers).",
            ),
            k("FactionLayers.RootSeed", "bool", "layers.rs", "A structure a mobile root source may plant anywhere."),
            k(
                "FactionLayers.BiomassRadius",
                "world units",
                "layers.rs",
                "Biomass spread radius (own units regenerate on biomass, enemy land units are slowed).",
            ),
            k(
                "FactionLayers.SporeCloudRadius",
                "world units",
                "layers.rs",
                "Own / allied units inside are radar-stealthed. Also an enhancement key.",
            ),
            k(
                "FactionLayers.DeathBiomass",
                "`{ Radius, Seconds }`",
                "layers.rs",
                "Shrinking biomass patch left when the unit dies.",
            ),
            k(
                "FactionLayers.PlantNodes",
                "`{ Unit, Every, Max }`",
                "layers.rs",
                "Drops a node unit every `Every` world units travelled (≥ 4), at most `Max` (1–64).",
            ),
            k(
                "FactionLayers.DeathGrove",
                "`{ Radius, Nodes, Unit }`",
                "layers.rs",
                "On death: permanent biomass and up to `Nodes` node units (≤ 32).",
            ),
            k(
                "Mutation",
                "`{ Branches, CostPct, CocoonSeconds, Charge, DamagePerCharge }`",
                "layers.rs",
                "Damage dealt / taken charges the unit (`DamagePerCharge` per point, `Charge` to fill); full charge allows a mutate order into one of `Branches` (unit ids) for `CostPct` % of its cost (default 15) after a `CocoonSeconds` cocoon (default 6).",
            ),
            k("Enhancements.<Name>.NewBiomassRadius", "world units", "layers.rs", "Enhancement: new biomass radius."),
            k("Enhancements.<Name>.NewRootReach", "world units", "layers.rs", "Enhancement: new root reach."),
            k("Enhancements.<Name>.NewBuildRange", "world units", "layers.rs", "Enhancement: new build range."),
        ],
    ),
    (
        "Salvage, deployables and hardpoints (Phase 125)",
        &[
            k("Salvage.HoldCapacity", "mass", "salvage.rs", "Reclaim hold of a salvage unit."),
            k("Salvage.ReclaimMultPct", "%", "salvage.rs", "Reclaim yield bonus."),
            k("Salvage.DropOff", "bool", "salvage.rs", "Accepts deliveries of held salvage."),
            k("Salvage.DeliveryBonusPct", "%", "salvage.rs", "Bonus on salvage delivered here."),
            k("Salvage.IsHauler", "bool", "salvage.rs", "Carries salvage between collectors and drop-offs."),
            k("Salvage.ServiceRadius", "world units", "salvage.rs", "Radius a drop-off / hauler serves."),
            k("Salvage.PropHarvestRadius", "world units", "salvage.rs", "Passive prop-harvest radius."),
            k("Salvage.PropHarvestRate", "mass/s", "salvage.rs", "Passive prop-harvest rate."),
            k("Salvage.PropHarvestYieldPct", "%; default 50", "salvage.rs", "Share of a prop's value harvested."),
            k("Salvage.AutoReclaimRadius", "world units", "salvage.rs", "Automatic wreck reclaim radius."),
            k("Salvage.AutoReclaimRate", "mass/s", "salvage.rs", "Automatic wreck reclaim rate."),
            k("Salvage.WreckPct", "%", "salvage.rs", "Share of the unit's mass left as a wreck."),
            k("Salvage.ReclaimHealRadius", "world units", "salvage.rs", "Reclaiming heals own units in this radius."),
            k("Salvage.AmmoMassPerShot", "mass", "salvage.rs", "Each shot consumes held salvage."),
            k("Salvage.WreckBombMass", "mass", "salvage.rs", "Mass converted into a wreck bomb."),
            k(
                "Salvage.Rebuild",
                "`{ Radius, CostPct, Seconds, MaxTier, CapPerWindow, WindowSeconds, FallbackT1, FallbackT2 }`",
                "salvage.rs",
                "Moving scrapyard: rebuilds own dead units of tier ≤ `MaxTier` within `Radius` for `CostPct` % in `Seconds`, at most `CapPerWindow` per `WindowSeconds`; `FallbackT1/T2` unit ids when the original cannot be rebuilt.",
            ),
            k(
                "Deploy",
                "`{ Mode, Seconds, StartDeployed, MovingBuildPct }`",
                "salvage.rs",
                "Deployable unit: `Mode` `Turret` (default) or another deploy mode, `Seconds` to (un)pack, `MovingBuildPct` build rate while mobile (default 50).",
            ),
            k(
                "Hardpoints",
                "`{ CostPct, SwapSeconds, Options = { { Name, Weapon = {..} }, .. } }`",
                "salvage.rs",
                "Modular weapon options a unit swaps between (`CostPct` of its cost, `SwapSeconds`).",
            ),
            k("Enhancements.<Name>.NewHoldCap", "mass", "salvage.rs", "Enhancement: new salvage hold."),
            k("Enhancements.<Name>.NewReclaimMultPct", "%", "salvage.rs", "Enhancement: new reclaim yield bonus."),
        ],
    ),
    (
        "Control fields, gates and drones (Phase 126)",
        &[
            k(
                "FactionLayers.FieldRadius",
                "world units",
                "fields.rs",
                "Projects a control field; touching fields of one army form a network.",
            ),
            k("FactionLayers.FieldSupply", "integer", "fields.rs", "Drone capacity the node adds to its network."),
            k("FactionLayers.SupplyCost", "integer", "fields.rs", "Capacity a drone uses."),
            k("FactionLayers.NeedsField", "bool", "fields.rs", "A drone: acts only inside an own field."),
            k("FactionLayers.FieldDecay", "bool", "fields.rs", "Loses health outside a field."),
            k("FactionLayers.FieldBuild", "bool", "fields.rs", "May only build inside an own field."),
            k("FactionLayers.RelayExtend", "world units", "fields.rs", "Relay drone: extends a primary field."),
            k("FactionLayers.PhaseGate", "bool", "fields.rs", "In-network teleport gate."),
            k("FactionLayers.DetectRadius", "world units", "fields.rs", "Reveals stealthed / cloaked enemies."),
            k("FactionLayers.OverchargeStun", "seconds", "fields.rs", "Stun applied by an overcharge shot."),
            k("FactionLayers.EmpShieldBreak", "bool", "fields.rs", "EMP hits collapse shields."),
            k(
                "FactionLayers.LatticeWell",
                "`{ EnergyPerSec, MassPerSec }`",
                "fields.rs",
                "Converts energy to mass while inside the army's primary network.",
            ),
            k(
                "FactionLayers.NetworkTether",
                "`{ Range, Width }`",
                "fields.rs",
                "Links networks over a distance (defaults 120 / 6).",
            ),
            k(
                "FactionLayers.NodeRedirect",
                "`{ Radius, Pct }`",
                "fields.rs",
                "Redirects a share of damage to nearby nodes (defaults 12 / 25 %).",
            ),
            k(
                "FactionLayers.DroneSpawner",
                "`{ Unit, PeriodSeconds, EnergyCost, MaxAlive }`",
                "fields.rs",
                "Spawns drones periodically (defaults 12 s / 200 E / 4). Also an enhancement key (defaults 15 s / 200 E / 2).",
            ),
            k(
                "FactionLayers.BeamRamp",
                "`{ MaxBonusPct, RampSeconds }`",
                "fields.rs",
                "Beam damage ramps up while firing at one target (defaults 60 % / 3 s).",
            ),
            k(
                "FactionLayers.ChainArc",
                "`{ Targets, Radius, StunSeconds }`",
                "fields.rs",
                "Hits chain to further targets (defaults 3 / 10 / 0).",
            ),
            k("Enhancements.<Name>.NewFieldRadius", "world units", "fields.rs", "Enhancement: new field radius."),
            k("Enhancements.<Name>.AddFieldSupply", "integer", "fields.rs", "Enhancement: more drone capacity."),
            k(
                "Enhancements.<Name>.NewResidualSeconds",
                "seconds",
                "fields.rs",
                "Enhancement: residual field time after a node dies.",
            ),
            k(
                "Enhancements.<Name>.TeleportNeedsField",
                "bool",
                "fields.rs",
                "Enhancement: teleport only to a point inside an own field.",
            ),
            k(
                "Enhancements.<Name>.TeleportCooldown",
                "seconds",
                "fields.rs",
                "Enhancement: cooldown between teleports.",
            ),
        ],
    ),
];

/// FA blueprint keys the engine honours (read by the same code as the farust keys). Listed in
/// the reference so modders know what has an effect; values as in FA.
pub const FA_KEYS: &[&str] = &[
    "CargoSlots",
    "ArmorType",
    "ReactivateTime",
    "Class2AttachSize",
    "Class3AttachSize",
    "DockingSlots",
    "MaxBuildDistance",
    "Min",
    "OmniRadius",
    "RadarRadius",
    "RepairRate",
    "StealthWaitTime",
    "StorageEnergy",
    "StorageMass",
    "TransportClass",
    "AI",
    "Add",
    "AdditionalDamage",
    "Adjacency",
    "Affects",
    "Air",
    "BankFactor",
    "BeamCollisionDelay",
    "BeamLifetime",
    "BombDropThreshold",
    "BreakOffDistance",
    "BreakOffTrigger",
    "BuffType",
    "Buffs",
    "BuildCostEnergy",
    "BuildCostMass",
    "BuildOnLayerCaps",
    "BuildRate",
    "BuildTime",
    "BuildUnit",
    "BuildableCategory",
    "BuildableCategoryAdds",
    "Categories",
    "Ceil",
    "Cloak",
    "CloakFieldRadius",
    "CombatTurnSpeed",
    "CommandCaps",
    "ContinuousBeam",
    "CountedProjectile",
    "Damage",
    "DamageRadius",
    "DamageType",
    "Defense",
    "Description",
    "Display",
    "DoTPulses",
    "Duration",
    "Economy",
    "Elevation",
    "EnabledByEnhancement",
    "EnergyChargeForFirstShot",
    "EnergyDrainPerSecond",
    "EnergyRequired",
    "EngineeringPods",
    "Enhancements",
    "FireOnDeath",
    "FireTargetLayerCapsTable",
    "FiringTolerance",
    "Floor",
    "Footprint",
    "FuelRechargeRate",
    "FuelUseTime",
    "General",
    "GuardScanRadius",
    "Health",
    "Help",
    "HoverOverAttack",
    "InitialDamage",
    "Intel",
    "JamRadius",
    "JammerBlips",
    "KMove",
    "KTurn",
    "Label",
    "LeadTarget",
    "MaintenanceConsumptionPerSecondEnergy",
    "MaintenanceConsumptionPerSecondMass",
    "ManualFire",
    "MaxAcceleration",
    "MaxAirspeed",
    "MaxBrake",
    "MaxHealth",
    "MaxHealthFactor",
    "MaxProjectileStorage",
    "MaxRadius",
    "MaxSpeed",
    "MinAirspeed",
    "MotionType",
    "Mult",
    "MuzzleBones",
    "MuzzleSalvoDelay",
    "MuzzleSalvoSize",
    "MuzzleVelocity",
    "Name",
    "NeedToComputeBombDrop",
    "NewBuildRate",
    "NewDamageMod",
    "NewDamageRadius",
    "NewDamageRadiusMod",
    "NewHealth",
    "NewJammerRadius",
    "NewMaxRadius",
    "NewOmniRadius",
    "NewRateOfFire",
    "NewRegenRate",
    "NewVisionRadius",
    "NukeInnerRingDamage",
    "NukeInnerRingRadius",
    "NukeOuterRingDamage",
    "NukeOuterRingRadius",
    "OnImpact",
    "PassOverkillDamage",
    "PersonalShield",
    "Physics",
    "PodUnitID",
    "Prerequisite",
    "ProductionPerSecondEnergy",
    "ProductionPerSecondMass",
    "ProjectileId",
    "RackBones",
    "RackFireTogether",
    "RadarStealth",
    "RadarStealthFieldRadius",
    "RangeCategory",
    "RateOfFire",
    "ReclaimEnergyMax",
    "ReclaimMassMax",
    "RegenCeiling",
    "RegenFloor",
    "RegenPerSecond",
    "RegenRate",
    "RemoveEnhancements",
    "RULEUCC_Teleport",
    "SelectionSizeX",
    "SelectionSizeZ",
    "Shield",
    "ShieldEnergyDrainRechargeTime",
    "ShieldMaxHealth",
    "ShieldRechargeTime",
    "ShieldRegenRate",
    "ShieldRegenStartTime",
    "ShieldSize",
    "SizeX",
    "SizeY",
    "SizeZ",
    "Slot",
    "Stacks",
    "StrategicIconName",
    "Stun",
    "TargetRestrictOnlyAllow",
    "TeleportEnergyMod",
    "TeleportMassMod",
    "TeleportTimeMod",
    "Transport",
    "TurnRate",
    "TurnSpeed",
    "TurretBonePitch",
    "TurretBoneYaw",
    "TurretYawRange",
    "TurretYawSpeed",
    "Turreted",
    "UpgradesTo",
    "Veteran",
    "VisionRadius",
    "Weapon",
    "WeaponCategory",
    "Winged",
    "ZephyrDamageMod",
    // Phase 193: artillery ballistics, spread, MinRadius, unpacking, missile physics, stun tiers.
    "Acceleration",
    "BallisticArc",
    "FiringRandomness",
    "InitialSpeed",
    "MinRadius",
    "MuzzleVelocityReduceDistance",
    "TargetAllow",
    "TrackTarget",
    "WeaponRepackTimeout",
    "WeaponUnpackAnimation",
    "WeaponUnpackAnimationRate",
    "WeaponUnpackLocksMotion",
    "WeaponUnpacks",
    // Sim-leftovers batch (rules 51): turret arcs, target priorities, toggles, capture,
    // hangars, torpedo/sonar/deflector/scry keys, stun tiers, pod slots.
    "Abilities",
    "Active",
    "AntiMissile",
    "CirclingTurnMult",
    "HeadingArcCenter",
    "InitialRemoteViewingEnergyDrain",
    "OnFire",
    "RULEUCC_Capture",
    "RULEUTC_ProductionToggle",
    "RedirectRateOfFire",
    "RemoteViewingRadius",
    "SlavedToBody",
    "SlavedToBodyArcRange",
    "SonarRadius",
    "StorageSlots",
    "TargetDisallow",
    "TargetLocation",
    "TargetPriorities",
    "ToggleCaps",
    "TurretYaw",
];

/// Generic sub-keys of farust blocks (documented in their block's value column) and literals the
/// scan picks up that are no blueprint keys.
#[cfg(test)]
const SCAN_SUBKEYS: &[&str] = &[
    "Allies",
    "Branches",
    "CapPerWindow",
    "Charge",
    "CocoonSeconds",
    "CostPct",
    "DamagePerCharge",
    "EnergyCost",
    "EnergyPerSec",
    "Every",
    "FallbackT1",
    "FallbackT2",
    "IncludeSelf",
    "Max",
    "MaxAlive",
    "MaxBonusPct",
    "MaxTier",
    "MassPerSec",
    "Mode",
    "MovingBuildPct",
    "Nodes",
    "Options",
    "Pct",
    "Period",
    "PeriodSeconds",
    "Radius",
    "RampSeconds",
    "Range",
    "Rebuild",
    "Seconds",
    "StartDeployed",
    "StunSeconds",
    "SwapSeconds",
    "Targets",
    "Unit",
    "Width",
    "WindowSeconds",
    "TeleportMaxRange",
];

// ---------------------------------------------------------------------------------------------
// Abilities
// ---------------------------------------------------------------------------------------------

/// What each [`crate::skirmish::BuffAffect`] changes (a test requires one row per affect).
pub const AFFECT_DOCS: &[(&str, &str)] = &[
    ("MaxHealth", "Maximum health (the current health keeps its missing amount; veterancy kept)."),
    ("Regen", "Health regenerated per second (base: `Defense.RegenRate`)."),
    (
        "RegenPercent",
        "Regeneration per second as a fraction of max health (replaces `Regen` while active; use `Mult`, with `Ceil` / `Floor` in hp/s).",
    ),
    ("BuildRate", "Build rate (`Economy.BuildRate`)."),
    ("VisionRadius", "Vision radius."),
    ("OmniRadius", "Omni sensor radius."),
    ("RadarRadius", "Radar radius."),
    ("Damage", "Weapon damage per shot (honours `Weapons`)."),
    ("DamageRadius", "Weapon splash radius (honours `Weapons`)."),
    ("MaxRadius", "Weapon range (honours `Weapons`)."),
    (
        "RateOfFire",
        "FA rule: new rate of fire = blueprint rate / value, so `Mult = 0.5` fires twice as fast (honours `Weapons`).",
    ),
    ("MoveMult", "Movement speed multiplier."),
    ("EnergyProduction", "Energy production per second."),
    ("MassProduction", "Mass production per second."),
];

/// `BuffBlueprint` fields.
pub const BUFF_FIELDS: &[Field] = &[
    f(
        "Name",
        "string, required in a file",
        "The name enhancements and auras refer to. A later mod's buff of the same name replaces an earlier one.",
    ),
    f("BuffType", "string; default: the name", "Stacking group."),
    f(
        "Stacks",
        "`REPLACE` (default) | `IGNORE` | `ALWAYS`",
        "Another buff of the same `BuffType`: REPLACE refreshes / replaces it, IGNORE keeps the old one, ALWAYS stacks.",
    ),
    f(
        "Duration",
        "seconds; ≤ 0 or absent = permanent",
        "How long one application lasts (auras re-apply it every period).",
    ),
    f(
        "Affects",
        "`{ Affect = { Add, Mult, Ceil, Floor, Weapons }, .. }`",
        "Per affect (table below): `(base + ΣAdd) × ΠMult`, clamped to the lowest `Floor` and the highest `Ceil` (FA `BuffCalculate`). Unknown affect names are ignored by the engine and reported by `farust mod check`.",
    ),
];

/// Aura table fields (`AuraSpec::from_value`).
pub const AURA_FIELDS: &[Field] = &[
    f("Radius", "world units, required", "Units within this distance of the owner receive the buffs."),
    f(
        "Period",
        "seconds; default 5",
        "How often the buffs are (re-)applied; give the buffs a `Duration` ≥ the period so they do not lapse in between.",
    ),
    f("Categories", "`'A B'` or `{ 'A', 'B' }`", "Only units with any of these categories (default: every unit)."),
    f("Allies", "bool; default false", "Also buff allied armies' units."),
    f("IncludeSelf", "bool; default false", "Also buff the owner."),
    f(
        "Buffs",
        "`{ 'Name', { inline buff }, .. }`, required",
        "Named `BuffBlueprint`s and / or inline buff tables (same fields, `Name` optional).",
    ),
];

/// Enhancement (`Enhancements = { <Name> = {..} }`) keys.
pub const ENHANCEMENT_FIELDS: &[Field] = &[
    f(
        "Slot",
        "`LCH` | `RCH` | `Back`; default `Back`",
        "One enhancement per slot (`Enhancements.Slots = { LCH = {}, .. }` lists them, FA style).",
    ),
    f("Name", "string", "Display name."),
    f("Prerequisite", "enhancement name", "Must be installed first (upgrade chains in one slot)."),
    f("RemoveEnhancements", "`{ 'Name', .. }`", "Removed when this one is installed."),
    f("BuildCostMass / BuildCostEnergy / BuildTime", "numbers", "Install cost; time is work at the unit's build rate."),
    f(
        "Buffs",
        "`{ 'Name', { inline buff }, .. }`",
        "Permanent buffs while installed (named `BuffBlueprint`s or inline tables).",
    ),
    f("Aura / Auras", "aura table(s)", "Auras while installed."),
    f(
        "NewHealth, NewRegenRate, NewBuildRate, NewVisionRadius, NewOmniRadius",
        "numbers",
        "FA keys, translated to one permanent buff (`NewHealth` adds max health).",
    ),
    f(
        "NewMaxRadius, NewRateOfFire, NewDamageRadius / NewDamageRadiusMod, ZephyrDamageMod / NewDamageMod / AdditionalDamage",
        "numbers",
        "FA keys on the primary (first) weapon: new range, new shots per second, splash, added damage.",
    ),
    f("ProductionPerSecondMass / ProductionPerSecondEnergy", "numbers", "Extra production while installed."),
    f(
        "ShieldMaxHealth, ShieldSize, ShieldRegenRate, ShieldRegenStartTime, ShieldRechargeTime, ShieldEnergyDrainRechargeTime, PersonalShield, PassOverkillDamage",
        "numbers / bools",
        "A shield while installed (FA `shield.lua` timing; see Shields).",
    ),
    f(
        "MaintenanceConsumptionPerSecondEnergy",
        "energy/s",
        "Upkeep while installed — charged for shields, stealth, cloak, jammer, fields, or with `MaintenanceActive = true`.",
    ),
    f("MaintenanceActive", "bool", "farust: charge the upkeep even without one of the effects above."),
    f(
        "CommandCaps = { RULEUCC_Teleport = true }",
        "table",
        "Grants teleport (an enhancement named `Teleporter` does too). Cost from the unit's `Economy.Teleport*` keys.",
    ),
    f("RadarStealth / Cloak", "bool", "Personal radar stealth / cloak while installed."),
    f(
        "RadarStealthFieldRadius / CloakFieldRadius",
        "world units",
        "Stealth / cloak field for own units around the unit.",
    ),
    f("NewJammerRadius", "world units", "Radar jammer."),
    f(
        "BuildableCategoryAdds",
        "category expression",
        "Extra build options (`TIER2` / `TIER3` in it also raise the engineering tier).",
    ),
    f(
        "Radius + RegenPerSecond [RegenCeiling, RegenFloor, MaxHealthFactor]",
        "numbers",
        "FA Seraphim regen aura: every 5 s, own T3-factory / gate / mobile-build units within `Radius` regenerate `RegenPerSecond` × max health per second (clamped).",
    ),
];

/// Unit-level ability keys.
pub const UNIT_ABILITY_FIELDS: &[Field] = &[
    f("Defense.RegenRate", "hp/s", "Base health regeneration (the `Regen` affect's base)."),
    f(
        "Defense.Shield = { ShieldMaxHealth, ShieldSize, ShieldRegenRate, ShieldRegenStartTime, ShieldRechargeTime, ShieldEnergyDrainRechargeTime, PersonalShield, PassOverkillDamage }",
        "table",
        "A blueprint shield: bubble (diameter `ShieldSize`) or personal. Collapse → `ShieldRechargeTime` s, then back full; energy stall → `ShieldEnergyDrainRechargeTime` s; regen resumes `ShieldRegenStartTime` s after a hit; a shot bigger than the remaining shield is swallowed unless `PassOverkillDamage = true`.",
    ),
    f("Aura / Auras", "aura table(s)", "farust: auras of the unit itself."),
    f("General.CommandCaps.RULEUCC_Teleport", "bool", "The unit can teleport."),
    f(
        "Economy.TeleportEnergyMod / TeleportMassMod / TeleportTimeMod",
        "numbers; default 0.01 each",
        "Teleport cost `BuildCostMass × TeleportMassMod + BuildCostEnergy × TeleportEnergyMod` energy, drained over `cost × TeleportTimeMod` seconds; the unit cannot move while charging and an energy stall pauses the charge.",
    ),
    f("Economy.TeleportMaxRange", "world units; default 0 = anywhere", "farust: teleport range limit."),
    f("Intel.RadarStealth / Intel.Cloak", "bool", "Personal stealth / cloak."),
];

/// Weapon keys for enhancement weapons and missile launchers.
pub const WEAPON_ABILITY_FIELDS: &[Field] = &[
    f("Label", "string", "Weapon name; `Weapons` filters and `EnabledByEnhancement` refer to it."),
    f("EnabledByEnhancement", "enhancement name", "The weapon only exists while that enhancement is installed."),
    f(
        "ManualFire + CountedProjectile",
        "bools",
        "A missile launcher: missiles are built at the unit's build rate, stored up to `MaxProjectileStorage` (1–20) and fired only by a launch order (range-checked).",
    ),
    f("MaxProjectileStorage", "1–20; default 1", "Missiles stored."),
    f("ProjectileEconomy", "`{ BuildCostMass, BuildCostEnergy, BuildTime }`", "farust: cost of one missile."),
    f(
        "NukeInnerRingDamage / NukeInnerRingRadius",
        "numbers",
        "A nuclear warhead (slower, stopped by strategic missile defence).",
    ),
];

// ---------------------------------------------------------------------------------------------
// CLI for modders
// ---------------------------------------------------------------------------------------------

/// `(command word(s), what a modder uses it for)`; the usage lines come from [`crate::USAGE`].
pub const MODDER_COMMANDS: &[(&str, &str)] = &[
    ("mods", "List installed mods, enable / disable them (persisted), show conflicts."),
    ("mod check", "Static check of a mod folder: manifest, every blueprint and buff, ability keys and references."),
    (
        "mod sandbox",
        "Spawn a mod unit in a headless test match, install its enhancements, print what its abilities do.",
    ),
    ("mod publish", "Publish / search / inspect / install mods on a rendezvous mod index."),
    (
        "rendezvous",
        "Run a rendezvous server (also a local mod index to test publishing: give it `--mods-dir`, `--ratings-dir` and `--replay-dir` in a test folder).",
    ),
    ("modding-ref", "Regenerate or check this reference."),
    ("skirmish", "Headless AI matches (`--mod DIR` loads your mod; `--built` lists what each army built)."),
    ("mission", "Play a mission headless."),
    ("mission-lint", "Check a mission file against the map and catalog; `--run` plays it."),
    ("modes", "List game modes (built-in, mods, user)."),
    ("challenge", "List / run challenges (missions with a `challenge` line)."),
    ("maps", "List stock, mod and user maps."),
    ("map-lint", "Validate a map folder."),
    ("mapgen", "Generate a random map folder."),
    ("unit", "Print an FA unit's stats and weapon labels (Forged Alliance's own units only)."),
    ("factions", "The faction registry, including mod factions."),
    ("faction new", "Scaffold a faction mod (see the faction kit)."),
    ("asset import", "Import art / audio into a content package."),
    ("asset pack", "Hash, check and bundle a content package."),
    ("asset install", "Install a content package bundle."),
];

// ---------------------------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------------------------

const HEADER: &str = "<!-- Generated by `farust modding-ref --write` from the engine's tables (src/modding_ref.rs). Do not edit by hand: a test fails when this file is stale. -->\n\n";

fn cell(s: &str) -> String {
    s.replace('|', "\\|").replace('\n', " ")
}

fn entry_table(out: &mut String, rows: &[Entry]) {
    out.push_str("| Keyword | Syntax | Meaning | Example |\n|---|---|---|---|\n");
    for r in rows {
        let _ = writeln!(out, "| `{}` | `{}` | {} | `{}` |", r.key, cell(r.syntax), cell(r.doc), cell(r.example));
    }
    out.push('\n');
}

fn field_table(out: &mut String, head: &str, rows: &[Field]) {
    let _ = writeln!(out, "| {head} | Value | Meaning |\n|---|---|---|");
    for r in rows {
        let _ = writeln!(out, "| `{}` | {} | {} |", cell(r.key), cell(r.value), cell(r.doc));
    }
    out.push('\n');
}

fn code_list(items: impl IntoIterator<Item = impl AsRef<str>>) -> String {
    items.into_iter().map(|s| format!("`{}`", s.as_ref())).collect::<Vec<_>>().join(", ")
}

fn render_mission() -> String {
    use crate::mission::{MedalTier, MissionDifficulty};
    use crate::skirmish::VictoryCondition;
    use crate::skirmish_ai::{Difficulty, Personality};
    let mut o = String::from(HEADER);
    o.push_str("# Mission DSL reference\n\n");
    o.push_str(
        "A mission is a line-based text file `*.farust-mission` (UTF-8, `#` starts a comment line, \
         `\"…\"` keeps spaces together). Positions are world units `X,Z` (the map's size in \
         `farust maps`) or a marker name from the map's `_save.lua`; times are `m:ss`. Check a file \
         with `farust mission-lint FILE --run TICKS`; the guide is [Missions and map packs](../missions-and-maps.md).\n\n",
    );
    o.push_str("## Statements\n\n");
    entry_table(&mut o, MISSION_STATEMENTS);
    o.push_str("## Conditions (`when …`)\n\nCombine with `and`.\n\n");
    entry_table(&mut o, MISSION_CONDITIONS);
    o.push_str("## Actions (`do …`)\n\nSeparate with `;`.\n\n");
    entry_table(&mut o, MISSION_ACTIONS);
    o.push_str("## Values\n\n");
    let _ = writeln!(o, "- `VICTORY`: {}", code_list(VictoryCondition::ALL.iter().map(|v| v.label())));
    let _ = writeln!(o, "- AI `DIFFICULTY`: {}", code_list(Difficulty::ALL.iter().map(|d| d.name())));
    let _ = writeln!(o, "- `personality`: {}", code_list(Personality::ALL.iter().map(|p| p.name())));
    let _ = writeln!(
        o,
        "- mission `difficulty`: {}",
        code_list(
            [MissionDifficulty::Easy, MissionDifficulty::Normal, MissionDifficulty::Hard].iter().map(|d| d.key())
        )
    );
    let _ = writeln!(o, "- challenge `CATEGORY`: {}", code_list(crate::challenge::CATEGORIES));
    let _ = writeln!(o, "- `score` `METRIC`: {}", code_list(crate::mission::ScoreMetric::ALL.iter().map(|m| m.key())));
    let _ = writeln!(o, "- `medal`: {}", code_list(MedalTier::ALL.iter().map(|m| m.key())));
    o.push_str("- `OP`: `<`, `<=`, `>`, `>=`, `==`\n- counts: `x1` … `x200`; armies: `0` … `7`\n");
    o
}

fn render_modes() -> String {
    let mut o = String::from(HEADER);
    o.push_str("# Game-mode file reference\n\n");
    let _ = write!(
        o,
        "A game mode is a line-based file `*.{}` (`#` comments) in a mod's `modes/` folder or the \
         user's `<data>/farust/modes/`. A mode is either victory-only, king of the hill (`hill`) or \
         survival (`wave_army` + `wave` + `survive`), never both. Check with \
         `farust mode-lint FILE [--map ID]`; list with `farust modes`. Guide: [Game modes](../game-modes.md).\n\n",
        crate::game_mode::MODE_EXT
    );
    entry_table(&mut o, MODE_STATEMENTS);
    o.push_str("## Values\n\n");
    let _ = writeln!(o, "- `VICTORY`: {}", code_list(crate::skirmish::VictoryCondition::ALL.iter().map(|v| v.label())));
    let _ = writeln!(o, "- wave `TOKEN`s: {} — or a literal blueprint id", code_list(crate::game_mode::UNIT_TOKENS));
    let _ = writeln!(
        o,
        "- built-in mode ids (taken): {}",
        code_list(crate::game_mode::builtin_modes().iter().map(|m| m.id.clone()))
    );
    o
}

fn render_manifest() -> String {
    let mut o = String::from(HEADER);
    o.push_str("# Mod manifest and layout reference\n\n");
    o.push_str("## Mod folder\n\n");
    field_table(&mut o, "Path", MOD_LAYOUT);
    o.push_str(
        "## `mod_info.lua`\n\nFA syntax, one `key = value` per line; no Lua runs (only these \
         assignments are read, other lines are ignored).\n\n",
    );
    field_table(&mut o, "Key", MOD_INFO_FIELDS);
    o.push_str("Example:\n\n```lua\n");
    o.push_str(EXAMPLE_MOD_INFO);
    o.push_str("```\n\n");
    o.push_str("## `package.toml` (content packages only)\n\n");
    field_table(&mut o, "Key", PACKAGE_TOML_FIELDS);
    let _ = writeln!(o, "Allowed package licences: {}.\n", code_list(crate::content_pack::ALLOWED_LICENCES));
    o.push_str("## `CREDITS.toml` (content packages only)\n\n`[[asset]]` tables:\n\n");
    field_table(&mut o, "Key", CREDITS_FIELDS);
    let _ = writeln!(o, "Allowed asset licences: {}.\n", code_list(crate::content_pack::ALLOWED_SOURCE_LICENCES));
    o.push_str(
        "## Identity\n\nA mod's identity is `name`, `uid`, `version` and a content hash over \
         `mod_info.lua` and every `.bp` file. Replays, saves and lobbies record it; peers with a \
         different hash get the host's copy streamed (≤ 32 MiB, ≤ 4096 files). Maps travel by their \
         own folder hash.\n",
    );
    o
}

/// The `mod_info.lua` example in the manifest reference (a test parses it).
pub const EXAMPLE_MOD_INFO: &str = "name = \"Rally Banner\"\nuid = \"rally-banner\"\nversion = \"1.0.0\"\nauthor = \"Your Name\"\ndescription = \"A banner bearer whose aura speeds up nearby tanks.\"\ndependencies = { \"base-pack ^1.0\" }\nconflicts = { \"old-banner\" }\n";

fn render_blueprints() -> String {
    let mut o = String::from(HEADER);
    o.push_str("# Blueprint extensions reference\n\n");
    o.push_str(
        "Mod units are FA `UnitBlueprint { … }` files. This page lists the keys **farust adds** on top \
         of FA's, then every FA key the engine reads (any other FA key is accepted and ignored). \
         Abilities (buffs, auras, shields, teleport, missile launchers) are detailed in the \
         [ability reference](abilities.md); faction files in the [faction kit](../faction-kit.md).\n\n",
    );
    for (title, keys) in BP_EXTENSIONS {
        let _ = writeln!(o, "## {title}\n\n| Key | Value | Meaning |\n|---|---|---|");
        for key in *keys {
            let _ = writeln!(o, "| `{}` | {} | {} |", key.path, cell(key.value), cell(key.doc));
        }
        o.push('\n');
    }
    o.push_str("## FA keys the engine reads\n\n");
    o.push_str(&code_list(FA_KEYS.iter().collect::<BTreeSet<_>>()));
    o.push('\n');
    o
}

fn render_abilities() -> String {
    let mut o = String::from(HEADER);
    o.push_str("# Ability reference\n\n");
    o.push_str(
        "Abilities are blueprint data: a unit gets them from its own blueprint or from an \
         enhancement, built from buffs, auras, shields, teleport, stealth / cloak and enhancement \
         weapons. The guide is [Ability mods](../ability-mods.md).\n\n",
    );
    o.push_str("## `BuffBlueprint`\n\nOne per `.bp` file anywhere under the mod's `units/`.\n\n");
    field_table(&mut o, "Field", BUFF_FIELDS);
    o.push_str("### Affects\n\n| Affect | Changes |\n|---|---|\n");
    for a in crate::skirmish::BuffAffect::ALL {
        let doc = AFFECT_DOCS.iter().find(|(k, _)| *k == a.key()).map_or("", |(_, d)| d);
        let _ = writeln!(o, "| `{}` | {} |", a.key(), cell(doc));
    }
    o.push_str("\nEach affect entry: `Add` (FA units, default 0), `Mult` (default 1), `Ceil`, `Floor`, and the farust `Weapons = { 'Label' }` filter for weapon affects.\n\n");
    o.push_str("Example:\n\n```lua\n");
    o.push_str(EXAMPLE_BUFF);
    o.push_str("\n```\n\n## Auras\n\n`Aura = { … }` or `Auras = { { … }, … }` on a unit or an enhancement.\n\n");
    field_table(&mut o, "Field", AURA_FIELDS);
    o.push_str("## Enhancements\n\n`Enhancements = { Slots = { … }, <Name> = { … }, … }`.\n\n");
    field_table(&mut o, "Key", ENHANCEMENT_FIELDS);
    o.push_str("## Unit keys\n\n");
    field_table(&mut o, "Key", UNIT_ABILITY_FIELDS);
    o.push_str("## Enhancement weapons and missile launchers (`Weapon = { { … } }`)\n\n");
    field_table(&mut o, "Key", WEAPON_ABILITY_FIELDS);
    o
}

/// The buff example in the ability reference (a test parses it).
pub const EXAMPLE_BUFF: &str = "BuffBlueprint {\n    Name = 'RallySpeed',\n    BuffType = 'RALLYSPEED',\n    Stacks = 'REPLACE',\n    Duration = 2,\n    Affects = {\n        MoveMult = { Mult = 1.25 },\n        Damage = { Add = 5, Weapons = { 'Cannon' } },\n    },\n}";

/// Usage lines of `farust --help` for one command (`"mod check"` → lines starting
/// `  farust mod ` that mention `check`; a first word alone → every line of that command).
pub fn usage_lines(cmd: &str) -> Vec<&'static str> {
    let mut words = cmd.split_whitespace();
    let first = words.next().unwrap_or("");
    let sub: Vec<&str> = words.collect();
    let prefix = format!("  farust {first} ");
    let exact = format!("  farust {first}");
    crate::USAGE
        .iter()
        .copied()
        .filter(|l| l.starts_with(&prefix) || *l == exact)
        .filter(|l| sub.iter().all(|s| l.contains(&format!(" {s} ")) || l.contains(&format!(" {s}|"))))
        .collect()
}

fn render_cli() -> String {
    let mut o = String::from(HEADER);
    o.push_str("# CLI reference for modders\n\n");
    o.push_str(
        "Commands a modder uses, with their usage line from `farust --help`. `--mod DIR|NAME` \
         (repeatable) loads a mod for that run without enabling it, in every command that loads the \
         game's units, maps or modes (`unit` / `units` read only Forged Alliance's own archive); \
         `GAME_DIR` is the Forged Alliance install (found automatically, see `farust platform`).\n\n",
    );
    for (cmd, what) in MODDER_COMMANDS {
        let _ = writeln!(o, "## `farust {cmd}`\n\n{what}\n\n```text");
        for l in usage_lines(cmd) {
            let _ = writeln!(o, "{}", l.trim_start());
        }
        o.push_str("```\n\n");
    }
    o
}

/// `(file name, content)` of every generated page.
pub fn render_all() -> Vec<(&'static str, String)> {
    vec![
        ("mission-dsl.md", render_mission()),
        ("game-modes.md", render_modes()),
        ("mod-manifest.md", render_manifest()),
        ("blueprint-extensions.md", render_blueprints()),
        ("abilities.md", render_abilities()),
        ("cli.md", render_cli()),
    ]
}

/// The committed pages' folder (`docs/modding/reference`).
pub fn default_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("docs").join("modding").join("reference")
}

/// Pages in `dir` that differ from [`render_all`] (missing counts as stale).
pub fn stale_pages(dir: &Path) -> Vec<&'static str> {
    render_all()
        .into_iter()
        .filter(|(name, text)| std::fs::read_to_string(dir.join(name)).ok().as_deref() != Some(text.as_str()))
        .map(|(name, _)| name)
        .collect()
}

/// `farust modding-ref [--write | --check] [--out DIR]`.
pub fn cmd_modding_ref(args: &[String]) -> Result<(), String> {
    let dir = crate::flag_str(args, "--out").map(PathBuf::from).unwrap_or_else(default_dir);
    if crate::has_flag(args, "--write") {
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        for (name, text) in render_all() {
            let p = dir.join(name);
            std::fs::write(&p, text).map_err(|e| format!("{}: {e}", p.display()))?;
            println!("wrote {}", p.display());
        }
        return Ok(());
    }
    if crate::has_flag(args, "--check") {
        let stale = stale_pages(&dir);
        if stale.is_empty() {
            println!("reference in {} is up to date ({} pages)", dir.display(), render_all().len());
            return Ok(());
        }
        return Err(format!(
            "stale reference page(s) in {}: {} (run `farust modding-ref --write`)",
            dir.display(),
            stale.join(", ")
        ));
    }
    for (name, text) in render_all() {
        println!("===== {name}\n{text}");
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Source scanning (used by the drift tests)
// ---------------------------------------------------------------------------------------------

#[cfg(test)]
/// The non-test part of a source file.
pub(crate) fn non_test(src: &str) -> &str {
    let mut from = 0;
    while let Some(p) = src[from..].find("\n#[cfg(test)]\n") {
        let at = from + p;
        let line_start = at + "\n#[cfg(test)]\n".len();
        let line_end = src[line_start..].find('\n').map_or(src.len(), |e| line_start + e);
        let line = src[line_start..line_end].trim_end();
        if line.contains("mod ") && line.ends_with('{') {
            return &src[..at];
        }
        from = line_start;
    }
    src
}

#[cfg(test)]
/// String literals of the outermost `match` arms between `start` and `end` (first occurrences
/// after `start`): lines that begin with `"word"` (optionally `k @ (`), alternatives joined by `|`,
/// at the smallest indentation seen in the region.
pub(crate) fn arm_keywords(src: &str, start: &str, end: &str) -> BTreeSet<String> {
    let s = src.find(start).unwrap_or_else(|| panic!("marker {start:?} not found"));
    let rest = &src[s..];
    let e = rest.find(end).unwrap_or_else(|| panic!("marker {end:?} not found"));
    let region = &rest[..e];
    let mut arms: Vec<(usize, Vec<String>)> = Vec::new();
    for line in region.lines() {
        let indent = line.len() - line.trim_start().len();
        let mut t = line.trim_start();
        if let Some(r) = t.strip_prefix("k @ (") {
            t = r;
        }
        if !t.starts_with('"') {
            continue;
        }
        let mut words = Vec::new();
        let mut cur = t;
        while let Some(r) = cur.strip_prefix('"') {
            let Some(close) = r.find('"') else { break };
            words.push(r[..close].to_string());
            cur = r[close + 1..].trim_start();
            match cur.strip_prefix('|') {
                Some(n) => cur = n.trim_start(),
                None => break,
            }
        }
        let cur = cur.trim_start_matches(')').trim_start();
        if cur.starts_with("=>") || cur.starts_with("if ") {
            arms.push((indent, words));
        }
    }
    let min = arms.iter().map(|(i, _)| *i).min().unwrap_or(0);
    arms.into_iter().filter(|(i, _)| *i == min).flat_map(|(_, w)| w).collect()
}

#[cfg(test)]
/// PascalCase keys read through a one-argument call `get*("Key")`, or a reader closure
/// `f("Key")` / `*_f("Key")` / `q("Key")`, in `src`.
pub(crate) fn read_keys(src: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let b = src.as_bytes();
    let mut i = 0;
    while let Some(p) = src[i..].find("(\"") {
        let at = i + p;
        i = at + 2;
        let mut j = at;
        while j > 0 && (b[j - 1].is_ascii_alphanumeric() || b[j - 1] == b'_') {
            j -= 1;
        }
        let callee = &src[j..at];
        if !(callee.starts_with("get") || callee == "f" || callee == "q" || callee.ends_with("_f")) {
            continue;
        }
        let Some(close) = src[i..].find('"') else { break };
        let key = &src[i..i + close];
        if src[i + close + 1..].starts_with(')')
            && key.chars().next().is_some_and(|c| c.is_ascii_uppercase())
            && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            out.insert(key.to_string());
        }
    }
    out
}

#[cfg(test)]
#[path = "modding_ref_tests.rs"]
mod tests;
