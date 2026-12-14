# Living structures (`Display.IdleLife`)

A finished structure can move and give off particles while it stands in the base: a turbine
spins, a pump bobs, a stack smokes, a radar dish turns and its status light blinks. In Forged
Alliance this lives in unit script code. In Frontier Rift a unit declares it as data, in its
blueprint under `Display.IdleLife`. The same table is used for the three bundled factions and
for mods.

`IdleLife` only changes what is drawn. The simulation never reads it, so adding, removing or
changing it does not change replays, desync checks or balance.

## When it plays

- Only for finished units. Ghosts and units still being built stay still.
- Items with `When = 'Always'` (the default) run for as long as the unit stands.
- Items with `When = 'Active'` run only while the unit works. They spin down, slide back and
  stop emitting while the unit is paused, short of energy or mass upkeep, has its intel or its
  shield turned off, is stunned or is being upgraded. They start again when it resumes.
- Items with `When = 'Stopped'` run only while a mobile unit stands still, and stop while it
  moves (FA plays a mobile unit's `Display.IdleEffects` this way: the ripples around a ship
  at anchor, the ground glow under a hovering engineer). On a structure they always run.
- Effects on the `Water` layer play only when the unit sits on water. `Land` effects play only
  on land.
- Units that are not visible (outside the view, or hidden by fog of war) emit no particles.

The developer switch `FARUST_IDLE_LIFE=0` turns idle life off (for before / after
benchmarks).

## Example

The Bloom Tap Root (`content/farust-content/units/bloom_tap_root/bloom_tap_root_unit.bp`):

```lua
Display = {
    IdleLife = {
        IdleClip = true,
        Rotators = {
            { Bone = 'collar_ring', Axis = 'y', Speed = 40, Accel = 20, When = 'Active' },
            { Bone = 'drill', Axis = 'y', Speed = 60, Accel = 30, When = 'Active' },
        },
        Sliders = {
            { Bone = 'pump_bulb', Goal = { 0, 0.04, 0 }, Speed = 0.05, Mode = 'PingPong', When = 'Active' },
        },
        Effects = {
            { Bone = 'cap_spire', Kind = 'Motes', Color = { 0.62, 1, 0.48 }, Scale = 0.45,
              Rate = 1.6, Offset = { 0, 0.15, 0 }, When = 'Active' },
        },
    },
},
```

## Keys

### Top level

| Key | Value | Meaning |
|---|---|---|
| `IdleClip` | `true` \| `false` (default) | Loop the art's `idle` animation clip (or `Display.AnimationIdle`). |
| `OpenClip` | a `Display` key (`'AnimationOpen'`) or a `.sca` path | Play this clip once and hold its last frame (FA mass fabricators opening). |
| `OpenWhen` | `'Always'` (default) \| `'Active'` | With `'Active'` the clip plays backwards (closes) while the unit is stopped. |
| `LoopClip` | a `Display` key or a `.sca` path | Loop this clip for as long as it runs (FA `Display.LoopingAnimation`). |
| `LoopWhen` | `'Always'` (default) \| `'Active'` | With `'Active'` the loop pauses while the unit is stopped. |
| `Rotators` | list of rotator tables | Bones that spin, or turn once and hold. |
| `Storage` | list of storage tables | Bones that follow the army's stored mass or energy (tanks that sink as the stores run low). |
| `Sliders` | list of slider tables | Bones that slide in their own frame. |
| `Effects` | list of effect tables | Particles at bones. |
| `Wheels` | list of bone names | Wheels of a land vehicle: they roll about their own x axis with the unit's ground speed (and while it turns on the spot). Ships, hover hulls and structures keep them still. |
| `ClipOnly` | list of bone names | Bones that only the unit's own animation clips move: a rotor its move clip spins, a factory arm its build clip swings, a dozer blade that must stay put. Nothing else moves them. |

A table that holds only `Wheels` and `ClipOnly` changes nothing else: the unit keeps playing
its own idle clip as before (no `IdleClip = true` needed).

### Rotator

| Key | Value | Meaning |
|---|---|---|
| `Bone` | bone name, required | Case does not matter. `''` is the unit's root. |
| `Axis` | `'x'` \| `'y'` \| `'z'`, required | Axis in the bone's own frame. |
| `Speed` | degrees per second, required | The sign sets the direction. Clamped to ±2000. |
| `Accel` | degrees per second² (default `0` = instant) | How fast it spins up and down. |
| `Goal` | degrees | Turn once to this angle at `Speed` and hold, instead of spinning. |
| `Sweep` | degrees | Swing between rest and this angle and back, instead of spinning; `Speed` is the peak speed (one swing takes `4 × Sweep / Speed` seconds). |
| `When` | `'Always'` (default) \| `'Active'` \| `'Stopped'` | See "When it plays". |

### Storage

| Key | Value | Meaning |
|---|---|---|
| `Bone` | bone name, required | Case does not matter. |
| `Resource` | `'Mass'` \| `'Energy'`, required | Which store of the owning army the bone follows. |
| `Empty` | `{ x, y, z }` in metres (default `{ 0, 0, 0 }`) | Offset in the bone's own frame with empty stores. |
| `Full` | `{ x, y, z }` in metres (default `{ 0, 0, 0 }`) | Offset with full stores. Must differ from `Empty`. |

The bone glides between the two as the army's stores change (FA `CreateStorageManip`).

### Slider

| Key | Value | Meaning |
|---|---|---|
| `Bone` | bone name, required | |
| `Goal` | `{ x, y, z }` in mesh units, required | Offset in the bone's own frame. |
| `Speed` | mesh units per second (default `1`) | |
| `Mode` | `'Hold'` (default) \| `'PingPong'` | `Hold` slides to the goal once and stays. `PingPong` glides between rest and the goal. |
| `When` | `'Always'` (default) \| `'Active'` \| `'Stopped'` | |

Slider and storage units differ on purpose, the same way they differ in FA. A slider
`Goal` is in raw mesh units, the units of the `.scm` file, like FA's `CreateSlider`
without `SetWorldUnits`. In the game it moves `Goal × UniformScale` metres, or for
content art fitted to its footprint, `Goal` times that fit. Storage `Empty` and `Full`
are metres, like FA's `CreateStorageManip`. Both are offsets in the bone's own frame.
Phase 211 measured every FA slider and storage bone this way; see
`fa_slider_and_storage_travel_matches_fa_metres`.

### Effect

Each effect needs at least one of `Kind`, `Emitter` or `Template`.

| Key | Value | Meaning |
|---|---|---|
| `Bone` / `Bones` | a bone name / a list of names (default: the root) | One spawn point per bone. At most 12 points per effect. |
| `Kind` | `'Glow'` \| `'Motes'` \| `'Smoke'` \| `'Steam'` \| `'Sparks'` \| `'Ripple'` | Built-in particle look. Needs no FA data. Also the fallback when `Emitter` cannot be loaded. |
| `Emitter` | FA emitter blueprint path (`/effects/emitters/x_emit.bp`) | Drawn when FA data is installed. |
| `EmitterOff` | FA emitter blueprint path | With `When = 'Active'`: drawn instead while the unit is stopped (a red status light). |
| `Template` | an FA `EffectTemplates` name | Expands to that template's emitters. |
| `Color` | `{ r, g, b }`, 0–4 (default white) | Tint of the built-in look. |
| `Scale` | 0.05–20 (default `1`) | Particle size. |
| `Offset` | `{ x, y, z }` world units | Moves the spawn point from the bone. |
| `Rate` | spawns per second per bone, 0–30 (default: the emitter's own rate or the kind's default) | Kind defaults: Glow 3, Motes 2, Smoke 2.5, Steam 2.5, Sparks 1.5, Ripple 0.6. |
| `Layer` | `'Land'` \| `'Water'` | Play only on that layer. |
| `When` | `'Always'` (default) \| `'Active'` \| `'Stopped'` | |

Unknown keys and wrong values are reported. The rest of the table still loads.

## Bones that move by their name

Bones do not move because of their name. A unit's wheels, rotors, radar dishes and factory
arms move only as its blueprint declares them (`Rotators`, `Sliders`, `Wheels`) or as its
animation clips move them (`ClipOnly` says so explicitly). Until Phase 212 the renderer still
moved some bones of a bundled-faction or mod unit for their name (`spinner` / `radar` spun,
`wheel` / `tire` rolled, factory `door` / `hatch` / `arm_` swung); the bundled factions now
declare all of them, and with the old rules on or off they draw the same motion
(`farust anim --content-motions`; the developer switch `FARUST_CONTENT_NAME_RULES=1` turns the
old rules back on for a comparison). `farust art-audit` prints a `LINT` line for every bone
that looks like one of those parts but that nothing declares: declare it, or it stays still.

FA units never move a bone by its name. What moves on them is what their scripts create
(below), their clips, and the engines FA hands a thrust controller (UEF transports and
gunships: `CreateThrustController` on `EngineRotateBones`).

## Forged Alliance units

FA units keep their idle life in Lua scripts. When FA data is installed the engine reads it
from the unit scripts and their base classes: `CreateRotator`, `CreateSlider`, attached
emitters, `AmbientEffects` templates, `Display.IdleEffects`, `Display.BlinkingLights`, sonar
pings and open / looping clips. A blueprint that declares `Display.IdleLife` replaces what was
read from the script. Units of a mod that is based on an FA unit can use this to change it.

`farust anim --coverage --idle` lists every FA unit with idle life (structures, and mobile
units such as ships with radar masts) with what was read, what is drawn and, per unit, what
could not be read, then every bone the renderer moves by itself with the script file and
function it comes from (`UES0201_script.lua: UES0201.RadarThread`). Add `--json` for a machine-readable list
and `--faction NAME` for one faction. Without FA data only the bundled factions are listed.
