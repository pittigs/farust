//! Phase 97: balance-parity harness tests (synthetic formulas always; FA data gated).

use super::*;
use crate::blueprint::parse_blueprint;

fn weapon(src: &str) -> RefWeapon {
    let root = parse_blueprint(&format!("UnitBlueprint {{ Weapon = {{ {{ {src} }}, }}, }}")).unwrap();
    RefWeapon::from_blueprint(root.get("Weapon").unwrap().table_list()[0]).unwrap()
}

#[test]
fn single_shot_cycle_rounds_rate_of_fire_to_ticks() {
    let w = weapon(
        "Damage = 24, RateOfFire = 1, MaxRadius = 18, MuzzleSalvoDelay = 0, MuzzleSalvoSize = 1, RackBones = { { MuzzleBones = { 'M' } } }",
    );
    assert_eq!(w.cycle, 10);
    assert_eq!(w.schedule, vec![(0, 1)]);
    assert!((w.dps() - 24.0).abs() < 1e-9);
    // RateOfFire 0.3 -> round(33.3) = 33 ticks.
    let w = weapon("Damage = 100, RateOfFire = 0.3, MaxRadius = 30");
    assert_eq!(w.cycle, 33);
}
