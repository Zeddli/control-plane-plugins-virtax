//! A point that lists two regions at one place (a run that ended unseen
//! left one beside the next, or public 2966's borrowed one): a start or a
//! wake from it makes one region for that place, the point's own machine's
//! made last; never another machine's.

use super::super::{Chains, fresh, made_for, mergeable, merged_name, one_per_place};
use crate::names::{MachineId, MemoryLayerName};
use crate::state::Region;

const GIB: u64 = 1 << 30;

fn region(at: u64, layers: &[&str]) -> Region {
    Region {
        at,
        size: GIB,
        layers: layers
            .iter()
            .map(|layer| MemoryLayerName::from(*layer))
            .collect(),
    }
}

fn newest(regions: &[Region]) -> Vec<&str> {
    regions
        .iter()
        .map(|region| region.layers.last().map_or("", |layer| layer.0.as_str()))
        .collect()
}

/// Two regions at 0, both the machine's own: neither is made, and the start
/// is refused, in words (#3045 made the one made last): a run that ended
/// unseen and a borrowed run a merge renamed for the machine look alike.
#[test]
fn two_own_regions_at_one_place_refuse_the_start() {
    let refused = one_per_place(
        &MachineId::from("m"),
        vec![region(0, &["m.18ed02"]), region(0, &["m.18ed05"])],
        &Chains::default(),
    )
    .expect_err("refused");
    assert!(
        refused.contains("two regions at one place (0) both look like the machine's own"),
        "{refused}"
    );
}

/// The machine's own region and another machine's at one place: only the
/// machine's own is made, whatever the other's stamp.
#[test]
fn of_an_own_region_and_another_machine_s_at_one_place_only_the_own_is_made() {
    let (kept, said) = one_per_place(
        &MachineId::from("m"),
        vec![region(0, &["m.18ed01"]), region(0, &["other.ffffff"])],
        &Chains::default(),
    )
    .expect("started");
    assert_eq!(newest(&kept), ["m.18ed01"]);
    assert!(
        said.iter().any(|said| said.contains("is not made")),
        "{said:?}"
    );
}

/// A place whose regions are all another machine's refuses the start, in
/// words.
#[test]
fn a_place_of_only_another_machine_s_regions_refuses_the_start() {
    let refused = one_per_place(
        &MachineId::from("m"),
        vec![region(0, &["other.18ed01"]), region(0, &["other.18ed02"])],
        &Chains::default(),
    )
    .expect_err("refused");
    assert!(
        refused.contains("no region at 0 that is certainly the machine's own"),
        "{refused}"
    );
}

/// A copy started from such a point takes the rule by the POINT's machine:
/// the source's own regions, never by the copy's id; two of them at one
/// place refuse it as they refuse the source.
#[test]
fn a_copy_takes_the_rule_by_the_point_s_machine() {
    let (kept, _) = one_per_place(
        &MachineId::from("src"),
        vec![
            region(0, &["base", "src.10"]),
            region(0, &["src.20"]),
            region(GIB, &["src.30"]),
        ],
        &Chains::default(),
    )
    .expect("started");
    assert_eq!(newest(&kept), ["src.20", "src.30"]);
    assert!(
        one_per_place(
            &MachineId::from("src"),
            vec![region(0, &["src.10"]), region(0, &["src.20"])],
            &Chains::default(),
        )
        .is_err()
    );
}

/// A sound point, its regions apart, is made as it is: one region all the
/// machine's own, and one a copy's, on the whole region of a point of the
/// machine it was copied from.
#[test]
fn a_sound_point_is_made_as_it_is() {
    let regions = vec![
        region(0, &["src.0a", "m.18ed01"]),
        region(GIB, &["m.18ed02"]),
    ];
    let chains = Chains {
        points: vec![(MachineId::from("src"), layers(&["src.0a"]))],
        regions: Vec::new(),
    };
    let (kept, said) =
        one_per_place(&MachineId::from("m"), regions.clone(), &chains).expect("started");
    assert_eq!(kept, regions);
    assert!(said.is_empty());
}

fn layers(names: &[&str]) -> Vec<MemoryLayerName> {
    names
        .iter()
        .map(|name| MemoryLayerName::from(*name))
        .collect()
}

/// What a start from a point of machine `of` listing `regions` comes to,
/// with the record's `points` and `regions` chains.
fn started(
    of: &str,
    regions: Vec<Region>,
    points: &[(&str, &[&str])],
    running: &[(&str, &[&str])],
) -> Result<Vec<Region>, String> {
    let chains = Chains {
        points: points
            .iter()
            .map(|(of, chain)| (MachineId::from(*of), layers(chain)))
            .collect(),
        regions: running
            .iter()
            .map(|(of, chain)| (MachineId::from(*of), layers(chain)))
            .collect(),
    };
    one_per_place(&MachineId::from(of), regions, &chains).map(|(kept, _)| kept)
}

/// A copy whose source point is removed, its source running on over the
/// point's layers: its base lies under the source's own, and it is made.
/// With its source and its source's points gone too, a place of one region
/// is still made (a line of copies whose sources are gone starts); where the
/// point shows two regions there, nothing tells its base, and the start is
/// refused, saying so.
#[test]
fn a_copy_whose_sources_are_gone_is_made_alone_in_its_place_and_refused_beside_another() {
    let copy = vec![region(0, &["src.0a", "cp.01", "cp.02"])];
    assert!(started("cp", copy.clone(), &[], &[("src", &["src.0a", "src.0b"])]).is_ok());
    assert!(
        started("cp", copy, &[], &[]).is_ok(),
        "alone in its place: made"
    );
    let beside = vec![
        region(0, &["src.0a", "cp.01", "cp.02"]),
        region(0, &["src.0a", "cp.01", "cp.03"]),
    ];
    let refused = started("cp", beside, &[], &[]).expect_err("two in one place, untold: refused");
    assert!(
        refused.contains("the point shows more than one region there"),
        "{refused}"
    );
}

/// A borrowed region alone in its place (a record that kept a region of a
/// run before whose place the machine's run since does not cover) is
/// refused where something proves it another machine's: here, the other
/// runs on the layer under the machine's own.
#[test]
fn a_borrowed_region_alone_in_its_place_is_refused_on_proof() {
    let regions = vec![region(0, &["a.01"]), region(4 * GIB, &["b.01", "a.02"])];
    assert!(started("a", regions, &[], &[("b", &["b.01"])]).is_err());
}

/// A copy of a copy: its base is the whole region of a point of the copy it
/// was made from, whose own base is its source's.
#[test]
fn a_copy_of_a_copy_is_made_on_the_point_it_was_made_from() {
    let regions = vec![region(0, &["src.0a", "cp.01", "cp2.01"])];
    assert!(started("cp2", regions, &[("cp", &["src.0a", "cp.01"])], &[]).is_ok());
}

/// A start from a point of a machine since removed, whose point the record
/// still has: all its layers are the point's machine's own, and it is made.
#[test]
fn a_point_of_a_machine_since_removed_is_made() {
    let regions = vec![region(0, &["gone.01", "gone.02"])];
    assert!(started("gone", regions, &[("gone", &["gone.01", "gone.02"])], &[]).is_ok());
}

/// A region over another machine's live layer (one it runs on, with no point
/// of it) is not made; the machine's own region beside it is.
#[test]
fn a_region_over_a_layer_another_runs_on_is_not_made_and_the_own_beside_it_is() {
    let regions = vec![region(0, &["b.01", "a.02"]), region(0, &["a.01", "a.03"])];
    let kept = started("a", regions, &[], &[("b", &["b.01"])]).expect("started");
    assert_eq!(newest(&kept), ["a.03"]);
}

/// Where the point shows two regions in one place, a region whose own layer
/// lies over the other machine's in that machine's chain is not made (the
/// strict tests), and the machine's own beside it is; alone in its place it
/// would be, as `not_caught_…` says.
#[test]
fn a_region_whose_own_layer_lies_over_another_s_is_not_made_beside_another() {
    let regions = vec![region(0, &["b.01", "a.02"]), region(0, &["a.00", "a.03"])];
    let kept = started(
        "a",
        regions,
        &[("b", &["b.01", "a.02"])],
        &[("b", &["b.01", "a.02", "b.03"])],
    )
    .expect("started");
    assert_eq!(newest(&kept), ["a.03"]);
}

/// A layer whose name says no machine is never taken for the machine's own
/// where the point shows several regions in that place; alone in its place,
/// the region is made as before.
#[test]
fn a_region_with_a_layer_that_names_no_machine_is_made_only_alone_in_its_place() {
    assert!(started("m", vec![region(0, &["base", "m.18ed01"])], &[], &[]).is_ok());
    let refused = started(
        "m",
        vec![
            region(0, &["base", "m.18ed01"]),
            region(0, &["base", "m.18ed02"]),
        ],
        &[],
        &[],
    )
    .expect_err("refused");
    assert!(refused.contains("names no machine"), "{refused}");
}

/// Three machines whose records an older build left naming each other's
/// regions (a's names b's region rb, c's names a's ra) are captured in turn,
/// each freeze naming its new layer as `fresh` names it, in the order a hold
/// freezes a record's regions: a, then c, then a again. A start from a's
/// last point makes no region that is not certainly a's: here none, so it is
/// refused, in words.
#[test]
fn a_start_from_regions_recorded_twice_over_three_captures_makes_none_uncertain() {
    let (a, b, c) = (
        MachineId::from("mch_a"),
        MachineId::from("mch_b"),
        MachineId::from("mch_c"),
    );
    let layer = |of: &MachineId| MemoryLayerName::from(fresh(&of.0));
    let chain = |layers: &[&MemoryLayerName]| {
        layers
            .iter()
            .map(|layer| (*layer).clone())
            .collect::<Vec<_>>()
    };
    // Each region made, its first layer named for the machine it was made for.
    let (b_made, a_made, c_made) = (layer(&b), layer(&a), layer(&c));
    // a captured: its record's rb, then ra.
    let (a_1, a_2) = (layer(&a), layer(&a));
    let first = [chain(&[&b_made]), chain(&[&a_made])];
    // c captured: its record's ra, then its own rc.
    let (c_3, c_4) = (layer(&c), layer(&c));
    let second = [chain(&[&a_made, &a_2]), chain(&[&c_made])];
    // a captured again: rb, then ra.
    let (a_5, a_6) = (layer(&a), layer(&a));
    let last = vec![
        Region {
            at: 0,
            size: GIB,
            layers: chain(&[&b_made, &a_1]),
        },
        Region {
            at: 0,
            size: GIB,
            layers: chain(&[&a_made, &a_2, &c_3]),
        },
    ];
    let chains = Chains {
        points: [
            first
                .iter()
                .map(|layers| (a.clone(), layers.clone()))
                .collect::<Vec<_>>(),
            second
                .iter()
                .map(|layers| (c.clone(), layers.clone()))
                .collect(),
            last.iter()
                .map(|region| (a.clone(), region.layers.clone()))
                .collect(),
        ]
        .concat(),
        regions: vec![
            (a.clone(), chain(&[&b_made, &a_1, &a_5])),
            (a.clone(), chain(&[&a_made, &a_2, &c_3, &a_6])),
            (b.clone(), chain(&[&b_made])),
            (c.clone(), chain(&[&a_made, &a_2, &c_3])),
            (c.clone(), chain(&[&c_made, &c_4])),
        ],
    };
    let started = one_per_place(&a, last, &chains);
    assert!(
        started.is_err(),
        "a region not certainly mch_a's is made: {started:?}"
    );
}

/// A merge never folds layers of a region that is not certainly the
/// machine's own into one named for it: that would take away the names the
/// start reads. Here the other machine is gone and no point names its
/// layers, so nothing else holds them back.
#[test]
fn a_merge_takes_nothing_of_a_region_not_certainly_the_machine_s_own() {
    let mut state = crate::state::State::new(64 << 20, Vec::new());
    for layer in ["b.01", "b.02", "a.01", "a.02"] {
        state.memory.insert(
            MemoryLayerName::from(layer),
            crate::state::MemoryLayer {
                size: 4096,
                segments: Vec::new(),
                whole: true,
                here: Default::default(),
            },
        );
    }
    let a = MachineId::from("a");
    assert_eq!(
        mergeable(
            &state,
            &a,
            &layers(&["b.01", "b.02", "a.01"]),
            &MemoryLayerName::from("a.02")
        ),
        Vec::<MemoryLayerName>::new(),
        "nothing of an uncertain region is merged"
    );
    assert_eq!(
        mergeable(
            &state,
            &a,
            &layers(&["a.00", "a.01"]),
            &MemoryLayerName::from("a.02")
        )
        .len(),
        0,
        "a.00 is not whole: no run of two"
    );
    state.memory.insert(
        MemoryLayerName::from("a.00"),
        state.memory[&MemoryLayerName::from("a.01")].clone(),
    );
    assert_eq!(
        mergeable(
            &state,
            &a,
            &layers(&["a.00", "a.01"]),
            &MemoryLayerName::from("a.02")
        ),
        layers(&["a.00", "a.01"]),
        "the machine's own region merges as before"
    );
}

/// A point the machine took after a start made its one region over another
/// machine's frozen layers (as 0.1.27's pick could): one region alone in its
/// place, the other machine still running over the layer under ours. It is
/// refused on that sign.
#[test]
fn a_point_taken_after_a_wrong_pick_is_refused_while_the_other_runs() {
    let regions = vec![region(0, &["b.01", "a.02", "a.05", "a.07"])];
    let refused = started("a", regions, &[], &[("b", &["b.01"])]).expect_err("refused");
    assert!(refused.contains("one machine b runs on"), "{refused}");
}

/// NOT CAUGHT, the residue: a point taken after a wrong pick, once the
/// lender captured since, alone in its place: no layer of it is one the
/// lender runs on, and nothing else is read as a sign where a place holds one
/// region (older builds' merges leave the same names on sound copies). It is
/// made.
#[test]
fn not_caught_a_wrong_pick_after_the_lender_s_own_capture_is_made() {
    let regions = vec![region(0, &["b.01", "a.02", "a.05", "a.07"])];
    assert!(started("a", regions, &[], &[("b", &["b.01", "a.02", "b.03"])]).is_ok());
}

/// The merged deep line, pinned: a copy an older build merged (its merged
/// layer named for the copy, under its source's layers), alone in its
/// place, wakes and moves from its own point: one_per_place, which the
/// start and the move's check before the hold both ask, makes it.
#[test]
fn a_copy_an_older_build_merged_wakes_and_moves_from_its_own_point() {
    let chain = ["copy.0aa", "src.0b0", "src.0b1", "copy.0c0", "copy.0c1"];
    let regions = vec![region(0, &chain), region(GIB, &["copy.0d0"])];
    let running: &[&str] = &[
        "copy.0aa", "src.0b0", "src.0b1", "copy.0c0", "copy.0c1", "copy.0c2",
    ];
    let kept =
        started("copy", regions.clone(), &[], &[("copy", running)]).expect("it wakes and moves");
    assert_eq!(kept, regions);
}

/// A merge inside a copy's base (a line of copies merges the layers its
/// sources left) names the merged layer for the machine the run's top was
/// made for, so the chain still reads as a copy's: its points start, and so
/// does a point of the source above it.
#[test]
fn a_merge_inside_a_copy_s_base_keeps_the_base_s_name_and_the_copy_still_starts() {
    let copy = MachineId::from("s-m32");
    let run = layers(&["s-m30.0a", "s-m31.0b"]);
    let merged = merged_name(&copy, &run);
    assert_eq!(made_for(&merged), Some("s-m31"));
    let reaching = merged_name(&copy, &layers(&["s-m31.0c", "s-m32.0d"]));
    assert_eq!(made_for(&reaching), Some("s-m32"));
    let after = vec![merged.0.as_str(), "s-m31.0c", "s-m32.0d", "s-m32.0e"];
    let parent: &[&str] = &["s-m30.0a", "s-m31.0b", "s-m31.0c"];
    assert!(
        started("s-m32", vec![region(0, &after)], &[], &[]).is_ok(),
        "the copy's point starts after its merge"
    );
    assert!(
        started("s-m31", vec![region(0, parent)], &[], &[("s-m32", &after)]).is_ok(),
        "the source's point still starts beside the merged copy"
    );
    let named_for_the_copy = vec!["s-m32.09", "s-m31.0c", "s-m32.0d"];
    assert!(
        started(
            "s-m31",
            vec![region(0, parent)],
            &[],
            &[("s-m32", &named_for_the_copy)]
        )
        .is_ok(),
        "beside a copy an older build merged (its merged layer named for the copy), the source's point starts"
    );
}
