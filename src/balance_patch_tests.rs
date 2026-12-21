//! Phase 118 tests: manifest, data diff, gates, seasons and the sample patch end to end on
//! synthetic blueprints (no FA data).

use super::*;
use crate::faction::synthetic::synthetic_fa_roots;

const SAMPLE: &str = "balance/samples/sample-striker-v1.0.0";

fn sample_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(SAMPLE)
}

fn sample() -> Patch {
    Patch::load(&sample_dir()).expect("sample patch loads")
}

/// A patch in memory (`dir` name decides the directory check).
fn patch_with(manifest: &str, files: Vec<(&str, &str)>, dir: &str) -> Patch {
    let mut p = Patch::parse_manifest(manifest, Path::new(dir)).unwrap();
    let info = format!("name = \"Balance patch {0}\"\nuid = \"balance-{0}\"\nversion = \"{1}\"\n", p.id, p.version);
    p.module = Mod::from_memory(&info, files.into_iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(), "t");
    p
}

fn manifest(id: &str, units: &str) -> String {
    format!(
        "[patch]\nid = \"{id}\"\nversion = \"1.0.0\"\ntitle = \"T\"\nbase_rules = {RULES_VERSION}\nstatus = \"proposed\"\n\n\
         [[changelog]]\nunits = [{units}]\nkind = \"buff\"\ntext = \"x\"\n"
    )
}

const TANK_HP: &str = "UnitBlueprint { Merge = true, Defense = { MaxHealth = 330 } }";

#[test]
fn sample_manifest_parses_and_is_valid() {
    let p = sample();
    assert_eq!((p.id.as_str(), p.version.as_str(), p.status.as_str()), ("sample-striker", "1.0.0", "sample"));
    assert_eq!(p.dir_name(), "sample-striker-v1.0.0");
    assert_eq!(p.uid(), "balance-sample-striker");
    assert_eq!(p.changelog.len(), 1);
    assert_eq!(p.changelog[0].units, ["UEL0201"]);
    assert_eq!(p.gates.factions, ["uef"]);
    assert_eq!(p.gates.expect, vec![Expect { faction: "uef".into(), vs: "cybran".into(), up: true, tolerance: None }]);
    assert_eq!(p.evidence.len(), 1);
    assert_eq!(p.manifest_problems(), Vec::<String>::new());
    assert_eq!(p.patched_ids().unwrap().into_iter().collect::<Vec<_>>(), ["UEL0201"]);
    // The season that runs it as arm B lists it.
    let s = Season::load(&Path::new(env!("CARGO_MANIFEST_DIR")).join("balance/seasons/sample-season.toml")).unwrap();
    assert!(s.arms.iter().any(|a| a.patches.iter().any(|d| d == SAMPLE)));
    assert_eq!(s.id, p.season);
}

/// When this fails after a `RULES_VERSION` bump: re-run the sample through the pipeline on
/// the new build (`farust balance-patch run --synthetic balance/samples/...`) and set its
/// `base_rules` (and the sample season's) to the new version, like the golden-hash file.
#[test]
fn sample_is_made_for_this_builds_rules() {
    assert_eq!(sample().base_rules, RULES_VERSION, "see the doc comment of this test");
    let s = Season::load(&Path::new(env!("CARGO_MANIFEST_DIR")).join("balance/seasons/sample-season.toml")).unwrap();
    assert_eq!(s.base_rules, RULES_VERSION);
}

#[test]
fn manifest_errors_are_reported() {
    // Unknown keys / tables / directions are hard errors (a typo must not drop a gate).
    let m = manifest("t", "\"UEL0201\"");
    assert!(Patch::parse_manifest(&m.replace("title", "titel"), Path::new("x")).unwrap_err().contains("titel"));
    assert!(Patch::parse_manifest(&format!("{m}\n[gate]\nseeds = \"1\"\n"), Path::new("x")).is_err());
    let bad_dir = format!("{m}\n[[gates.expect]]\nfaction = \"uef\"\nvs = \"aeon\"\ndirection = \"sideways\"\n");
    assert!(Patch::parse_manifest(&bad_dir, Path::new("x")).unwrap_err().contains("sideways"));
    assert!(Patch::parse_manifest("[patch]\nid = \"a\"\n", Path::new("x")).unwrap_err().contains("base_rules"));
    // Static problems.
    let p = patch_with(
        &m.replace("status = \"proposed\"", "status = \"live\"").replace("kind = \"buff\"", "kind = \"tweak\""),
        vec![
            ("units/UEL0201_unit.bp", "UnitBlueprint { Defense = { MaxHealth = 330 } }"),
            ("units/UEL0106_unit.bp", "UnitBlueprint { Merge = true, Display = { Mesh = 'x' } }"),
            ("units/b/UEL0106_unit.bp", TANK_HP),
        ],
        "wrong-dir",
    );
    let probs = p.manifest_problems().join("\n");
    for want in ["status 'live'", "kind 'tweak'", "expected 't-v1.0.0'", "needs Merge = true", "'Display'", "two files"]
    {
        assert!(probs.contains(want), "missing '{want}' in:\n{probs}");
    }
    // Adopted patches must cite player evidence.
    let p = patch_with(&m.replace("proposed", "adopted"), vec![("units/UEL0201_unit.bp", TANK_HP)], "t-v1.0.0");
    assert!(p.manifest_problems().iter().any(|e| e.contains("player evidence")));
    let with_ev = format!(
        "{}\n[[evidence]]\nkind = \"playtest\"\ncite = \"docs/PLAYTEST.md session 3\"\n",
        m.replace("proposed", "adopted")
    );
    let p = patch_with(&with_ev, vec![("units/UEL0201_unit.bp", TANK_HP)], "t-v1.0.0");
    assert_eq!(p.manifest_problems(), Vec::<String>::new());
}

#[test]
fn flatten_and_diff_name_every_changed_leaf() {
    let a = crate::blueprint::parse_blueprint(
        "UnitBlueprint { General = { UnitName = '<LOC x>MA12 Striker' }, Defense = { MaxHealth = 300 }, \
         Weapon = { { Label = 'MainGun', Damage = 24 }, { Label = 'Aux', Damage = 2 } } }",
    )
    .unwrap();
    let mut b = a.clone();
    crate::blueprint::merge_into(
        &mut b,
        &crate::blueprint::parse_blueprint(
            "UnitBlueprint { Merge = true, Defense = { MaxHealth = 330 }, Weapon = { {}, { Damage = 3 } } }",
        )
        .unwrap(),
    );
    assert_eq!(unit_name(&a), "MA12 Striker");
    let f = flatten(&a);
    assert_eq!(f.get("Weapon[1:MainGun].Damage"), Some(&Leaf::Num(24.0)));
    let before = BTreeMap::from([("UEL0201".to_string(), a)]);
    let after = BTreeMap::from([("UEL0201".to_string(), b)]);
    let d = diff_roots(&before, &after, &BTreeSet::from(["UEL0201".to_string()]));
    assert_eq!(d.len(), 1);
    let lines: Vec<String> = d[0].fields.iter().map(FieldChange::describe).collect();
    assert_eq!(lines, ["Defense.MaxHealth: 300 → 330 (+10.0 %)", "Weapon[2:Aux].Damage: 2 → 3 (+50.0 %)"]);
    assert!(d[0].direct);
}

fn validate_synthetic(p: &Patch) -> (Vec<GateResult>, Vec<UnitDiff>) {
    let (g, d, _, _) = validate(p, &synthetic_fa_roots(), &[]).unwrap();
    (g, d)
}

fn failed(g: &[GateResult]) -> Vec<String> {
    g.iter().filter(|g| !g.passed).map(|g| format!("{}: {}", g.name, g.detail)).collect()
}

#[test]
fn validation_gates_catch_stale_changelogs_noops_and_old_rules() {
    let ok = patch_with(&manifest("t", "\"UEL0201\""), vec![("units/UEL0201_unit.bp", TANK_HP)], "t-v1.0.0");
    let (g, d) = validate_synthetic(&ok);
    assert!(failed(&g).is_empty(), "{:?}", failed(&g));
    assert_eq!(d[0].fields.len(), 1);
    // A changelog naming a unit the data does not change, and a changed unit without a note.
    let p = patch_with(&manifest("t", "\"UEL0106\""), vec![("units/UEL0201_unit.bp", TANK_HP)], "t-v1.0.0");
    let f = failed(&validate_synthetic(&p).0).join("\n");
    assert!(f.contains("changed without a changelog entry: UEL0201") && f.contains("unchanged units: UEL0106"), "{f}");
    // A data file that sets the value it already has.
    let p = patch_with(
        &manifest("t", "\"UEL0201\""),
        vec![("units/UEL0201_unit.bp", "UnitBlueprint { Merge = true, Defense = { MaxHealth = 300 } }")],
        "t-v1.0.0",
    );
    assert!(failed(&validate_synthetic(&p).0).join("\n").contains("changes no value"));
    // Unknown unit: the merge itself fails.
    let p = patch_with(&manifest("t", "\"XYZ0001\""), vec![("units/XYZ0001_unit.bp", TANK_HP)], "t-v1.0.0");
    assert!(failed(&validate_synthetic(&p).0).join("\n").contains("unknown blueprint XYZ0001"));
    // Made for other rules.
    let old = manifest("t", "\"UEL0201\"").replace(&format!("base_rules = {RULES_VERSION}"), "base_rules = 1");
    let p = patch_with(&old, vec![("units/UEL0201_unit.bp", TANK_HP)], "t-v1.0.0");
    assert!(failed(&validate_synthetic(&p).0).join("\n").contains("made for rules v1"));
}

/// The patch is a ruleset only where it is loaded: the stock catalog keeps the stock value,
/// and a game with the patch records its identity, so its replays (and only those) need it.
#[test]
fn patch_is_a_recorded_ruleset_and_stock_rules_are_untouched() {
    let p = sample();
    let nodir = Path::new("/nonexistent");
    let stock = Catalog::from_roots_with_mods(nodir, synthetic_fa_roots(), &[]).unwrap();
    let patched = Catalog::from_roots_with_mods(nodir, synthetic_fa_roots(), std::slice::from_ref(&p.module)).unwrap();
    let hp = |c: &Catalog| c.get("UEL0201").unwrap().max_hp / crate::sim::SCALE;
    assert_eq!((hp(&stock), hp(&patched)), (300, 330));
    assert!(stock.mods.is_empty());
    assert_eq!(patched.mods, vec![p.module.identity()]);
    assert_eq!(patched.mods[0].uid, "balance-sample-striker");
    // A replay recorded with the patch is refused without it and accepted with it.
    assert!(crate::mods::check_match(&patched.mods, &stock.mods, "replay").unwrap_err().contains("--mod"));
    assert!(crate::mods::check_match(&patched.mods, &patched.mods, "replay").is_ok());
    assert!(crate::mods::check_match(&stock.mods, &patched.mods, "replay").is_err());
    // Any data edit changes the recorded hash (a new version must be a new directory).
    let mut files = p.module.files.clone();
    files[0].1 = files[0].1.replace("330", "331");
    let edited = Mod::from_memory(&p.module.mod_info, files, "x");
    assert_ne!(edited.identity(), p.module.identity());
}

#[test]
fn seasons_assign_arms_deterministically_by_share() {
    let text = "[season]\nid = \"s1\"\ntitle = \"t\"\nbase_rules = 1\nstatus = \"sample\"\n\n\
                [[arm]]\nname = \"A\"\nshare = 70\npatches = []\n\n[[arm]]\nname = \"B\"\nshare = 30\npatches = [\"p\"]\n";
    let s = Season::parse(text).unwrap();
    let n = 20_000u64;
    let b = (0..n).filter(|&m| s.arm_for_match(m).name == "B").count() as f64 / n as f64;
    assert!((b - 0.30).abs() < 0.015, "B share {b}");
    // Pure function of season id and match id.
    let again = Season::parse(text).unwrap();
    assert!((0..500).all(|m| s.arm_for_match(m).name == again.arm_for_match(m).name));
    let other = Season::parse(&text.replace("\"s1\"", "\"s2\"")).unwrap();
    assert!((0..500).any(|m| s.arm_for_match(m).name != other.arm_for_match(m).name));
    // A control arm and two distinct arms are required.
    assert!(Season::parse(&text.replace("patches = []", "patches = [\"q\"]")).unwrap_err().contains("control"));
    assert!(Season::parse(&text.replace("name = \"B\"", "name = \"A\"")).is_err());
    assert!(Season::parse(&text.replace("share = 30", "share = 0")).is_err());
}

#[test]
fn ladder_results_aggregate_per_arm_and_pairing() {
    let text = "# synthetic test data, not player results\n\
                season=s1 arm=A factions=uef,cybran winner=0\n\
                season=s1 arm=A factions=cybran,uef winner=0\n\
                season=s1 arm=A factions=uef,cybran winner=1\n\
                season=s1 arm=A factions=uef,cybran winner=draw\n\
                season=s1 arm=B map=SCMP_009 factions=uef,cybran winner=0\n\
                season=s1 arm=B factions=cybran,uef winner=1\n\
                season=s1 arm=B factions=uef,uef winner=0\n";
    let rs = parse_results(text).unwrap();
    assert_eq!(rs.len(), 7);
    let by = tally_by_arm(&rs);
    // Pairs are keyed alphabetically: cybran first.
    let a = &by["A"][&("cybran".to_string(), "uef".to_string())];
    assert_eq!((a.wins, a.losses, a.draws), (2, 1, 1));
    let b = &by["B"][&("cybran".to_string(), "uef".to_string())];
    assert_eq!((b.wins, b.losses, b.draws), (0, 2, 0), "mirror match skipped");
    let s = season_summary(&rs, "B");
    assert!(s.contains("cybran vs uef: A 50.0 %") && s.contains("*B* 0.0 %") && s.contains("B − A: -50.0"), "{s}");
    assert!(parse_results("arm=A factions=uef winner=0").unwrap_err().contains("A,B"));
    assert!(parse_results("arm=A factions=uef,aeon winner=2").is_err());
}

/// Exit: the sample patch goes data change → harness → tuner check → release notes with
/// one call (synthetic data, short games), and the self-play part is reproducible.
#[test]
fn sample_patch_runs_the_whole_pipeline_on_synthetic_data() {
    let p = sample();
    let run = RunOptions {
        threads: 4,
        seeds: Some("1".into()),
        ai_seeds: Some("1".into()),
        max_ticks: Some(3_000),
        ..RunOptions::default()
    };
    let rep = run_pipeline(&p, &Data::Synthetic, &run).unwrap();
    let stage_ok = |stage: &str| rep.gates.iter().filter(|g| g.stage == stage).all(|g| g.passed);
    assert!(stage_ok("validate") && stage_ok("harness"), "{:?}", failed(&rep.gates));
    assert!(rep.gates.iter().any(|g| g.stage == "tuner"), "tuner stage ran");
    // Harness: the patch shows up as measured TTK, DPS untouched, parity kept.
    let h = &rep.harness[0];
    assert_eq!(h.id, "UEL0201");
    assert!(h.after.dps_ttk_ok());
    let ttk = |u: &UnitReport| u.ttk.as_ref().unwrap().1.engine.unwrap();
    assert!(ttk(&h.after) > ttk(&h.before));
    assert_eq!(h.before.dps[0].1.engine, h.after.dps[0].1.engine);
    // Tuner: uef against the three other FA factions, 2 games each per rules set.
    assert_eq!(rep.pairings.len(), 3);
    assert!(rep.pairings.iter().all(|r| r.before.games() == 2 && r.after.games() == 2));
    assert_eq!(rep.ai_check.as_ref().map(|a| a.games), Some(2));
    // Release notes carry every stage.
    let notes = render_notes(&rep);
    for want in [
        "# Balance patch sample-striker v1.0.0",
        "`Defense.MaxHealth: 300 → 330 (+10.0 %)`",
        "| UEL0201 Tank | DPS vs land |",
        "| uef vs cybran |",
        "Tuned `hard` vs `hard52`",
        "## Player evidence",
        "- [x] validate: changelog covers the data change",
        "RULES_VERSION` (v",
    ] {
        assert!(notes.contains(want), "release notes miss '{want}':\n{notes}");
    }
    assert!(render_json(&rep).starts_with("{\"patch\":\"sample-striker\""));
    // Self-play results parse as a season, and a second run reproduces them bit for bit.
    let rs = parse_results(&rep.ab_results).unwrap();
    assert_eq!(rs.len(), 12);
    assert_eq!(tally_by_arm(&rs).len(), 2);
    let again = run_pipeline(&p, &Data::Synthetic, &run).unwrap();
    assert_eq!(again.ab_results, rep.ab_results);
}

#[test]
fn expectations_allow_game_count_noise_but_not_a_real_move_the_wrong_way() {
    let t = |wins: u32, losses: u32| PairTally { wins, losses, draws: 0, ticks: 0 };
    let row =
        |b: PairTally, a: PairTally| PairingRow { faction: "uef".into(), vs: "cybran".into(), before: b, after: a };
    let up = Expect { faction: "uef".into(), vs: "cybran".into(), up: true, tolerance: None };
    // One game of 40 the wrong way is noise (2 SE ≈ 4.9 points).
    assert!(expect_gate(&up, &[row(t(1, 39), t(0, 40))]).passed);
    // 20 → 10 of 40 is not.
    let g = expect_gate(&up, &[row(t(20, 20), t(10, 30))]);
    assert!(!g.passed && g.detail.contains("2 standard errors"), "{}", g.detail);
    // Moving the expected way always passes; a declared tolerance replaces the noise bound.
    assert!(expect_gate(&up, &[row(t(10, 30), t(20, 20))]).passed);
    let strict = Expect { tolerance: Some(0.0), ..up.clone() };
    assert!(!expect_gate(&strict, &[row(t(1, 39), t(0, 40))]).passed);
    let down = Expect { up: false, ..up.clone() };
    assert!(!expect_gate(&down, &[row(t(10, 30), t(20, 20))]).passed);
    // A pairing that was not played fails.
    assert!(!expect_gate(&Expect { vs: "aeon".into(), ..up }, &[row(t(1, 1), t(1, 1))]).passed);
}

/// The pairing gate holds a pairing to the declared bar or two standard errors, whichever is
/// larger: one game of 24 over the bar is noise, a move no game count explains is not.
#[test]
fn worsen_gate_allows_game_count_noise_but_not_a_real_move_away_from_even() {
    let t = |wins: u32, losses: u32| PairTally { wins, losses, draws: 0, ticks: 0 };
    let row =
        |b: PairTally, a: PairTally| PairingRow { faction: "uef".into(), vs: "cybran".into(), before: b, after: a };
    // The sample on rules 51: 10 → 6 wins of 24 is +16.7 points against 15, inside 2 SE.
    let g = worsen_gate(&[row(t(10, 14), t(6, 18))], 15.0);
    assert!(g.passed && g.detail.contains("2 standard errors"), "{}", g.detail);
    // 12 → 2 of 24 is far beyond it.
    let g = worsen_gate(&[row(t(12, 12), t(2, 22))], 15.0);
    assert!(!g.passed && g.detail.contains("fails beyond"), "{}", g.detail);
    // With enough games the declared bar bites: 400 → 300 of 800 is +12.5 against 5 (2 SE ≈ 5).
    assert!(!worsen_gate(&[row(t(400, 400), t(300, 500))], 5.0).passed);
    // Moving toward 50 % always passes.
    assert!(worsen_gate(&[row(t(2, 22), t(12, 12))], 0.0).passed);
}

/// Phase 228: the tuned-AI gate fails a drop only when it is beyond both the declared bar
/// and two standard errors of the difference.
#[test]
fn ai_drop_gate_needs_more_than_noise_to_fail() {
    // The Phase 190 failure: 1.5 games of 12 (2 SE = 37.5 points).
    let g = ai_drop_gate(75.0, 62.5, 12, 10.0, "uef");
    assert!(g.passed, "{}", g.detail);
    assert!(g.detail.contains("37.5"), "{}", g.detail);
    // A real collapse fails even at 24 games (2 SE = 26.7).
    assert!(!ai_drop_gate(75.0, 40.0, 24, 10.0, "uef").passed);
    // With enough games the declared bar is the bar.
    let big = ai_drop_gate(70.0, 58.0, 400, 10.0, "uef");
    assert!(!big.passed && big.detail.contains("declared"), "{}", big.detail);
    assert!(ai_drop_gate(70.0, 61.0, 400, 10.0, "uef").passed);
    // Gains never fail.
    assert!(ai_drop_gate(40.0, 90.0, 4, 0.0, "uef").passed);
}
