//! Properties of the MCP tools' argument validation and evaluation, through
//! `bevy_mcp_harness::fuzz` (the tools themselves need a running app; these are the pure
//! parts they are built from). Each property states the contract against an independent
//! oracle, so a refactor that changes what is accepted fails here.

use bevy_mcp_harness::fuzz::{self, ClickSelector, SequenceStep, WaitCondition};
use proptest::prelude::*;
use serde_json::{Map, Value, json};

// ---------------------------------------------------------------------------
// input_sequence
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum StepShape {
    Ticks(u64),
    Device(&'static str, bool),
    TwoKeys,
    Unknown,
    NotAnObject,
}

fn step_shape() -> impl Strategy<Value = StepShape> {
    prop_oneof![
        // Near-u64::MAX waits after small ones are what a wrapping sum lets through.
        4 => prop_oneof![0u64..=200, 3000u64..=4000, u64::MAX - 200..=u64::MAX]
            .prop_map(StepShape::Ticks),
        4 => (prop::sample::select(&["keyboard", "mouse", "gamepad"][..]), any::<bool>())
            .prop_map(|(d, obj)| StepShape::Device(d, obj)),
        1 => Just(StepShape::TwoKeys),
        1 => Just(StepShape::Unknown),
        1 => Just(StepShape::NotAnObject),
    ]
}

fn step_json(shape: &StepShape) -> Value {
    match shape {
        StepShape::Ticks(n) => json!({"ticks": n}),
        StepShape::Device(device, true) => json!({ *device: {"key": "KeyW"} }),
        StepShape::Device(device, false) => json!({ *device: "KeyW" }),
        StepShape::TwoKeys => json!({"keyboard": {}, "ticks": 1}),
        StepShape::Unknown => json!({"joystick": {}}),
        StepShape::NotAnObject => json!(["ticks", 1]),
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 1024, ..ProptestConfig::default() })]

    /// Accepted iff: at most 100 steps, a finite `tick_ms`, every step exactly one of
    /// keyboard|mouse|gamepad (object params) or ticks, and the ticks sum (without wrapping)
    /// to at most 3600. The `u64::MAX` tick shapes are the regression for the wrapping sum
    /// that let `[3000, u64::MAX - 2999]` through and then overflowed a `Duration`.
    #[test]
    fn plan_sequence_accepts_exactly_the_valid_scripts(
        shapes in prop_oneof![
            3 => prop::collection::vec(step_shape(), 0..6),
            1 => prop::collection::vec(step_shape(), 0..110),
        ],
        tick_ms in prop_oneof![
            Just(None),
            (-10.0f64..2000.0).prop_map(Some),
            Just(Some(f64::NAN)),
            Just(Some(f64::INFINITY)),
        ],
    ) {
        let steps: Vec<Value> = shapes.iter().map(step_json).collect();
        let mut total: u128 = 0;
        let valid = shapes.len() <= 100
            && tick_ms.is_none_or(f64::is_finite)
            && shapes.iter().all(|shape| match shape {
                StepShape::Ticks(n) => {
                    total += u128::from(*n);
                    total <= 3600
                }
                StepShape::Device(_, is_object) => *is_object,
                _ => false,
            });
        match fuzz::plan_sequence(&steps, tick_ms) {
            Ok((tick, plan)) => {
                prop_assert!(valid, "accepted an invalid script: {steps:?}");
                prop_assert_eq!(plan.len(), shapes.len());
                let ms = tick.as_secs_f64() * 1000.0;
                prop_assert!((1.0 - 1e-9..=1000.0 + 1e-9).contains(&ms), "tick {ms} ms");
                for (step, shape) in plan.iter().zip(&shapes) {
                    match (step, shape) {
                        (SequenceStep::Wait(n), StepShape::Ticks(m)) => prop_assert_eq!(n, m),
                        (SequenceStep::Device(d, params), StepShape::Device(e, true)) => {
                            prop_assert_eq!(d.as_str(), *e);
                            prop_assert_eq!(params, &json!({"key": "KeyW"}));
                        }
                        other => prop_assert!(false, "plan/shape mismatch {other:?}"),
                    }
                }
            }
            Err(message) => {
                prop_assert!(!valid, "rejected a valid script ({message}): {steps:?}");
                prop_assert!(!message.is_empty());
            }
        }
    }
}

// ---------------------------------------------------------------------------
// wait_until
// ---------------------------------------------------------------------------

proptest! {
    #[test]
    fn plan_wait_follows_its_table(
        source in prop::sample::select(&["game_state", "game_ui", "game_screenshot"][..]),
        path in prop::option::of("[a-z.]{0,8}"),
        equals in prop::option::of(any::<i32>().prop_map(|n| json!(n))),
        text in prop::option::of(prop_oneof!["[a-zA-Z]{1,6}", Just("   ".to_owned())]),
    ) {
        let needle = text.as_deref().map(str::trim).filter(|t| !t.is_empty());
        let expected_ok = source != "game_screenshot"
            && match (needle, &equals) {
                (Some(_), Some(_)) | (None, None) => false,
                (Some(_), None) => source == "game_ui",
                (None, Some(_)) => true,
            };
        match fuzz::plan_wait(source, path.clone(), equals.clone(), text.as_deref()) {
            Ok((method, condition)) => {
                prop_assert!(expected_ok);
                prop_assert_eq!(method, if source == "game_ui" { "ui" } else { "state" });
                match condition {
                    WaitCondition::UiText(n) => {
                        prop_assert_eq!(n, needle.unwrap().to_lowercase());
                    }
                    WaitCondition::PathEquals(p, v) => {
                        prop_assert_eq!(p, path.unwrap_or_default());
                        prop_assert_eq!(Some(v), equals);
                    }
                }
            }
            Err(_) => prop_assert!(!expected_ok),
        }
    }
}

#[test]
fn wait_met_compares_at_the_path_and_ui_text_means_any_node() {
    let payload = json!({"hp": 10, "pos": {"x": 1.0}, "list": [1, 2]});
    let at = |path: &str, value: Value| WaitCondition::PathEquals(path.to_owned(), value);
    assert!(fuzz::wait_met(&at("hp", json!(10.0)), &payload));
    assert!(fuzz::wait_met(&at("pos.x", json!(1)), &payload));
    assert!(fuzz::wait_met(&at("list.1", json!(2)), &payload));
    assert!(
        fuzz::wait_met(&at("", payload.clone()), &payload),
        "empty path = whole payload"
    );
    assert!(!fuzz::wait_met(&at("missing", json!(0)), &payload));
    assert!(
        fuzz::wait_met(&at("missing", json!(null)), &payload),
        "absent reads as null"
    );
    let ui = WaitCondition::UiText("play".into());
    assert!(fuzz::wait_met(&ui, &json!({"nodes": [{}]})));
    assert!(!fuzz::wait_met(&ui, &json!({"nodes": []})));
    assert!(!fuzz::wait_met(&ui, &json!({"unchanged": true})));
}

// ---------------------------------------------------------------------------
// json_path / values_equal
// ---------------------------------------------------------------------------

fn leaf() -> impl Strategy<Value = Value> {
    prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<i64>().prop_map(|n| json!(n)),
        any::<u64>().prop_map(|n| json!(n)),
        (-1e9f64..1e9).prop_map(|n| json!(n)),
        "[a-z]{0,6}".prop_map(Value::String),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 512, ..ProptestConfig::default() })]

    /// Whatever is placed at a dotted path (object keys, array indices) is found there.
    #[test]
    fn json_path_finds_what_was_placed(
        segments in prop::collection::vec(prop_oneof![
            "[a-z_]{1,4}".prop_map(|k| (Some(k), 0usize)),
            (0usize..4).prop_map(|i| (None, i)),
        ], 1..6),
        value in leaf(),
        filler in leaf(),
    ) {
        let mut root = value.clone();
        for (key, index) in segments.iter().rev() {
            root = match key {
                Some(key) => json!({ key.clone(): root }),
                None => {
                    let mut items = vec![filler.clone(); *index];
                    items.push(root);
                    Value::Array(items)
                }
            };
        }
        let path: Vec<String> = segments
            .iter()
            .map(|(key, index)| key.clone().unwrap_or_else(|| index.to_string()))
            .collect();
        prop_assert_eq!(fuzz::json_path(&root, &path.join(".")), Some(&value));
        prop_assert_eq!(fuzz::json_path(&root, ""), Some(&root));
    }

    /// Integers compare exactly (entity ids above 2^53 included); integral floats equal the
    /// same integer; equality is reflexive and symmetric.
    #[test]
    fn values_equal_is_exact_on_integers_and_lenient_on_shape(
        a in any::<u64>(),
        b in any::<u64>(),
        small in -(1i64 << 52)..(1i64 << 52),
        x in leaf(),
        y in leaf(),
    ) {
        prop_assert_eq!(fuzz::values_equal(&json!(a), &json!(b)), a == b);
        prop_assert!(fuzz::values_equal(&json!(small), &json!(small as f64)));
        prop_assert!(fuzz::values_equal(&x, &x));
        prop_assert_eq!(fuzz::values_equal(&x, &y), fuzz::values_equal(&y, &x));
        prop_assert!(!fuzz::values_equal(&json!(a), &json!(a.to_string())), "no string coercion");
    }
}

// ---------------------------------------------------------------------------
// game_assert
// ---------------------------------------------------------------------------

proptest! {
    #![proptest_config(ProptestConfig { cases: 512, ..ProptestConfig::default() })]

    /// For numbers: `eq` xor `ne`, `gt` = ¬`lte`, `lt` = ¬`gte`; and every expectation yields
    /// exactly one outcome.
    #[test]
    fn numeric_assertions_are_consistent(actual in -1000i32..1000, value in -1000i32..1000) {
        let mut payloads = Map::new();
        payloads.insert("game_state".into(), json!({"n": actual}));
        let outcome = |op: &str| {
            let exp = [json!({"source": "game_state", "path": "n", "op": op, "value": value})];
            let (passed, failures) = fuzz::evaluate_expectations(&exp, &payloads);
            assert_eq!(passed as usize + failures.len(), 1);
            passed == 1
        };
        prop_assert_ne!(outcome("eq"), outcome("ne"));
        prop_assert_ne!(outcome("gt"), outcome("lte"));
        prop_assert_ne!(outcome("lt"), outcome("gte"));
        prop_assert_eq!(outcome("eq"), actual == value);
        prop_assert_eq!(outcome("gt"), actual > value);
        prop_assert_eq!(outcome("lt"), actual < value);
        // Equal values: the boundary every strict/non-strict pair differs on (random pairs
        // almost never hit it — the first mutation run's `lt` → `lte` survived).
        let equal = |op: &str| {
            let exp = [json!({"source": "game_state", "path": "n", "op": op, "value": actual})];
            fuzz::evaluate_expectations(&exp, &payloads).0 == 1
        };
        prop_assert!(!equal("lt") && !equal("gt") && equal("lte") && equal("gte"));
    }
}

#[test]
fn assert_sources_gate_what_gets_fetched() {
    let ok = [
        json!({"source": "game_ui", "op": "exists"}),
        json!({"source": "game_state"}),
    ];
    let sources = fuzz::assert_sources(&ok).unwrap();
    assert_eq!(
        sources.into_iter().collect::<Vec<_>>(),
        ["game_state", "game_ui"]
    );
    for bad in [
        vec![],
        vec![json!({"source": "game_screenshot"})],
        vec![json!({"source": "game_state"}), json!({})],
        vec![json!({"source": 5})],
    ] {
        assert!(fuzz::assert_sources(&bad).is_err(), "{bad:?}");
    }
}

#[test]
fn text_contains_needs_a_string_needle() {
    let mut payloads = Map::new();
    payloads.insert("game_ui".into(), json!({"nodes": [{"text": "Play"}]}));
    let run = |exp: Value| fuzz::evaluate_expectations(&[exp], &payloads);
    assert_eq!(
        run(json!({"source": "game_ui", "op": "text_contains", "value": "pla"})).0,
        1
    );
    assert_eq!(
        run(json!({"source": "game_ui", "text_contains": "PLAY"})).0,
        1
    );
    assert_eq!(
        run(json!({"source": "game_ui", "text_contains": "quit"})).0,
        0
    );
    // A missing or non-string needle used to read as "" — in every text, a vacuous pass.
    let (passed, failures) = run(json!({"source": "game_ui", "op": "text_contains"}));
    assert_eq!(passed, 0);
    assert!(failures[0]["error"].is_string(), "{failures:?}");
    let (passed, _) = run(json!({"source": "game_ui", "op": "text_contains", "value": 5}));
    assert_eq!(passed, 0);
}

// ---------------------------------------------------------------------------
// click_node
// ---------------------------------------------------------------------------

fn ui_node() -> impl Strategy<Value = Value> {
    (
        any::<bool>(),
        "[A-Za-z ]{0,6}",
        prop::option::of("[A-Za-z_]{0,6}"),
        0u64..6,
        (0i32..1000, 0i32..1000, 0i32..300, 0i32..300),
    )
        .prop_map(|(clickable, text, name, entity, (x, y, w, h))| {
            let mut node = json!({"clickable": clickable, "text": text, "entity": entity, "rect": [x, y, w, h]});
            if let Some(name) = name {
                node["name"] = json!(name);
            }
            node
        })
}

proptest! {
    /// The target is the FIRST clickable node the selector matches, and the click lands in
    /// its rect's center. A rect copied from the dump (integers) into the selector (floats)
    /// matches — whole-value JSON equality never did (`560.0 != 560`).
    #[test]
    fn click_target_is_the_first_clickable_match(
        nodes in prop::collection::vec(ui_node(), 0..8),
        needle in "[a-z]{0,2}",
        pick in any::<prop::sample::Index>(),
    ) {
        let dump = json!({"nodes": nodes});
        let clickable = |n: &&Value| n["clickable"] == json!(true);
        let check = |selector: ClickSelector, oracle: Option<&Value>| {
            match (fuzz::find_click_target(&dump, &selector), oracle) {
                (Ok((node, [cx, cy])), Some(expected)) => {
                    assert_eq!(node, expected);
                    let r: Vec<f64> = node["rect"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
                    assert_eq!([cx, cy], [r[0] + r[2] / 2.0, r[1] + r[3] / 2.0]);
                }
                (Err(_), None) => {}
                (got, want) => panic!("selector result {:?}, oracle {want:?}", got.map(|(n, _)| n)),
            }
        };
        // Text, value or name (the generated nodes carry text and sometimes a name).
        let by_text = nodes.iter().filter(clickable).find(|n| {
            [&n["text"], &n["name"]]
                .iter()
                .any(|field| field.as_str().is_some_and(|s| s.to_lowercase().contains(&needle)))
        });
        check(ClickSelector::from_params(Some(needle.clone()), None, None).unwrap(), by_text);

        if !nodes.is_empty() {
            let target = pick.get(&nodes);
            let rect: Vec<f64> =
                target["rect"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
            let by_rect = nodes.iter().filter(clickable).find(|n| n["rect"] == target["rect"]);
            check(ClickSelector::from_params(None, None, Some(rect)).unwrap(), by_rect);
            let id = target["entity"].as_u64().unwrap();
            let by_entity = nodes.iter().filter(clickable).find(|n| n["entity"] == json!(id));
            check(ClickSelector::from_params(None, Some(id), None).unwrap(), by_entity);
        }
    }
}

#[test]
fn click_selector_needs_exactly_one_selector() {
    assert!(ClickSelector::from_params(None, None, None).is_err());
    assert!(ClickSelector::from_params(Some("a".into()), Some(1), None).is_err());
    assert!(ClickSelector::from_params(Some("a".into()), None, Some(vec![0.0; 4])).is_err());
    assert!(ClickSelector::from_params(None, Some(1), Some(vec![])).is_err());
}

// ---------------------------------------------------------------------------
// read_guide / markdown sections / labels
// ---------------------------------------------------------------------------

#[test]
fn every_indexed_guide_section_is_readable() {
    let index = fuzz::read_guide(None, None).unwrap();
    let mut checked = 0;
    for guide in ["playtest", "bugreport", "agents", "readme"] {
        let doc = fuzz::read_guide(Some(guide.into()), None).unwrap();
        assert!(
            index.contains(&format!("`{guide}`")),
            "{guide} is in the index"
        );
        for (title, body) in fuzz::markdown_sections(&doc) {
            assert!(
                index.contains(&format!("- {title}\n")),
                "{guide}: {title} is indexed"
            );
            let read = fuzz::read_guide(Some(guide.into()), Some(title.clone())).unwrap();
            // A title that is a prefix of an earlier one resolves to that one; otherwise the
            // section itself comes back.
            assert!(read.starts_with("## "), "{guide}/{title}");
            if read == body {
                checked += 1;
            }
        }
    }
    assert!(
        checked > 20,
        "most sections resolve to themselves ({checked})"
    );
    assert!(fuzz::read_guide(Some("nope".into()), None).is_err());
    assert!(fuzz::read_guide(Some("playtest".into()), Some("no such section".into())).is_err());
}

proptest! {
    /// Sections tile the document from its first `## ` heading to the end.
    #[test]
    fn markdown_sections_tile_the_document(
        lines in prop::collection::vec(prop_oneof![
            "## [a-z ]{0,6}".prop_map(|s| s),
            "### [a-z]{0,4}".prop_map(|s| s),
            "[a-z #]{0,8}".prop_map(|s| s),
        ], 0..20),
    ) {
        let doc = lines.join("\n");
        let sections = fuzz::markdown_sections(&doc);
        let doc_lines: Vec<&str> = doc.lines().collect();
        let first = doc_lines.iter().position(|l| l.starts_with("## "));
        let expected = first.map(|i| doc_lines[i..].join("\n"));
        let joined = (!sections.is_empty())
            .then(|| sections.iter().map(|(_, body)| body.as_str()).collect::<Vec<_>>().join("\n"));
        prop_assert_eq!(joined, expected);
    }

    /// Labels become `[A-Za-z0-9_-]{1,64}`, and sanitizing is idempotent.
    #[test]
    fn labels_are_sanitized_idempotently(label in "\\PC{0,100}") {
        let clean = fuzz::sanitize_label(&label);
        prop_assert!(!clean.is_empty() && clean.len() <= 64);
        prop_assert!(clean.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'));
        prop_assert_eq!(fuzz::sanitize_label(&clean), clean.clone());
    }

    /// A run name is accepted exactly when it is one path component naming a folder in the
    /// runs folder: never a path, the folder itself or its parent.
    #[test]
    fn run_names_stay_in_the_runs_folder(
        name in prop_oneof![
            "\\PC{0,20}",
            "[a-z0-9./\\\\-]{0,12}",
            Just(".".to_owned()),
            Just("..".to_owned()),
            Just("a\0b".to_owned()),
            "[a-z]{129,140}",
        ]
    ) {
        let mut parts = std::path::Path::new(&name).components();
        let one_folder = matches!(parts.next(), Some(std::path::Component::Normal(part)) if part == name.as_str())
            && parts.next().is_none()
            && !name.contains(['\\', '\0'])
            && name.len() <= 128;
        prop_assert_eq!(fuzz::plain_folder_name(&name), one_folder, "{:?}", name);
    }
}

// ---------------------------------------------------------------------------
// Boundaries and branches the first mutation run found untested
// ---------------------------------------------------------------------------

#[test]
fn plan_sequence_limits_are_inclusive() {
    let keyboard = json!({"keyboard": {"key": "KeyW"}});
    assert!(
        fuzz::plan_sequence(&vec![keyboard.clone(); 100], None).is_ok(),
        "100 steps"
    );
    assert!(
        fuzz::plan_sequence(&vec![keyboard; 101], None).is_err(),
        "101 steps"
    );
    assert!(
        fuzz::plan_sequence(&[json!({"ticks": 3600})], None).is_ok(),
        "3600 ticks"
    );
    assert!(
        fuzz::plan_sequence(&[json!({"ticks": 1800}), json!({"ticks": 1800})], None).is_ok(),
        "3600 ticks over two steps"
    );
    assert!(
        fuzz::plan_sequence(&[json!({"ticks": 3601})], None).is_err(),
        "3601 ticks"
    );
}

#[test]
fn read_guide_finds_sections_by_unnumbered_title() {
    let by_number = fuzz::read_guide(Some("playtest".into()), Some("6".into())).unwrap();
    let by_title = fuzz::read_guide(Some("playtest".into()), Some("Screenshots".into())).unwrap();
    let by_prefix = fuzz::read_guide(Some("playtest".into()), Some("screensh".into())).unwrap();
    assert!(by_number.starts_with("## 6"), "{}", &by_number[..40]);
    assert_eq!(by_title, by_number);
    assert_eq!(by_prefix, by_number);
}

#[test]
fn exists_passes_on_any_non_null_value() {
    let mut payloads = Map::new();
    payloads.insert(
        "game_state".into(),
        json!({"zero": 0, "empty": "", "null": null}),
    );
    let exists = |path: &str| {
        fuzz::evaluate_expectations(
            &[json!({"source": "game_state", "path": path, "op": "exists"})],
            &payloads,
        )
        .0 == 1
    };
    assert!(exists("zero") && exists("empty"), "falsy values exist");
    assert!(!exists("null") && !exists("missing"));
}

#[test]
fn a_missed_text_click_names_the_needle() {
    let dump = json!({"nodes": [{"clickable": true, "text": "Play", "rect": [0, 0, 1, 1]}]});
    let selector = ClickSelector::from_params(Some("Quit".into()), None, None).unwrap();
    let err = fuzz::find_click_target(&dump, &selector).unwrap_err();
    assert!(err.contains("\"quit\""), "{err}");
}

// ---------------------------------------------------------------------------
// ui_tree diffs, comparisons, aiming, clicking entities, schemas, world waits
// ---------------------------------------------------------------------------

/// A UI row list: unique entity ids (rows keep their dump order), each with some text.
fn ui_rows() -> impl Strategy<Value = Vec<Value>> {
    prop::collection::btree_map(0u64..40, "[a-c]{0,2}", 0..12).prop_flat_map(|rows| {
        let rows: Vec<Value> = rows
            .into_iter()
            .map(|(id, text)| json!({"entity": id, "text": text}))
            .collect();
        Just(rows).prop_shuffle()
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// Applying a diff reproduces the next dump exactly; it answers whenever the rows both
    /// dumps hold keep their order (the oracle), and never otherwise.
    #[test]
    fn ui_diff_reproduces_the_next_dump(previous in ui_rows(), next in ui_rows()) {
        let ids = |rows: &[Value]| rows.iter().map(|r| r["entity"].as_u64().unwrap()).collect::<Vec<_>>();
        let (before, after) = (ids(&previous), ids(&next));
        let common_before: Vec<u64> = before.iter().copied().filter(|id| after.contains(id)).collect();
        let common_after: Vec<u64> = after.iter().copied().filter(|id| before.contains(id)).collect();
        match fuzz::ui_diff(&previous, &next) {
            Some(diff) => {
                prop_assert_eq!(&common_before, &common_after);
                prop_assert_eq!(fuzz::apply_ui_diff(&previous, &diff), next.clone());
                let unchanged = next.iter().filter(|row| previous.contains(row)).count();
                let listed = diff["added"].as_array().unwrap().len() + diff["changed"].as_array().unwrap().len();
                prop_assert_eq!(listed + unchanged, next.len(), "only what changed is listed");
            }
            None => prop_assert_ne!(common_before, common_after),
        }
    }

    /// `compare_op` against plain Rust comparisons.
    #[test]
    fn compare_ops_match_their_definitions(a in -50i64..50, b in -50i64..50, frac in any::<bool>()) {
        let x = if frac { json!(a as f64 + 0.5) } else { json!(a) };
        let xf = x.as_f64().unwrap();
        let (yf, y) = (b as f64, json!(b));
        for (op, expected) in [("eq", xf == yf), ("ne", xf != yf), ("gt", xf > yf), ("gte", xf >= yf), ("lt", xf < yf), ("lte", xf <= yf)] {
            prop_assert_eq!(fuzz::compare_op(op, &x, &y), Ok(expected), "{} {} {}", x, op, y);
        }
        prop_assert!(fuzz::compare_op("gt", &json!("1"), &y).is_err(), "ordering needs numbers");
        prop_assert!(fuzz::compare_op("zz", &x, &y).is_err());
    }

    /// On a linear camera (pixels = counts / gain), one secant step recovers the gain, so the
    /// next correction lands on the center.
    #[test]
    fn secant_gain_recovers_a_linear_response(gain in prop_oneof![-3.0f64..-0.05, 0.05f64..3.0], error in -600.0f64..600.0, probe in -40.0f64..40.0) {
        let after = error - probe / gain;
        match fuzz::secant_gain(probe, error, after) {
            Some(estimate) => {
                prop_assert!((estimate - gain).abs() < 1e-6 * gain.abs().max(1.0), "{} vs {}", estimate, gain);
                prop_assert!((after - estimate * after / gain).abs() < 1e-6 * after.abs().max(1.0));
            }
            None => prop_assert!((probe / gain).abs() < 0.5, "only a sub-pixel response is unusable"),
        }
    }

    /// click_entity tries the center first, every point lies inside both the viewport and the
    /// entity's box, and an entity entirely outside the view gives none.
    #[test]
    fn click_points_lie_inside_the_view_and_the_box(
        bx in -800i32..1600, by in -800i32..1600, bw in 0i32..600, bh in 0i32..600,
    ) {
        let (cx, cy) = (bx + bw / 2, by + bh / 2);
        let target = json!({"center": [cx, cy], "bounding_box": [bx, by, bw, bh]});
        let points = fuzz::click_points(&target, &json!([0, 0, 1280, 800]));
        for [x, y] in &points {
            prop_assert!((0.0..1280.0).contains(x) && (0.0..800.0).contains(y));
            prop_assert!(*x >= bx as f64 && *x <= (bx + bw) as f64 && *y >= by as f64 && *y <= (by + bh) as f64);
        }
        let center_inside = (0..1280).contains(&cx) && (0..800).contains(&cy);
        prop_assert_eq!(points.first() == Some(&[cx as f64, cy as f64]), center_inside);
        if bx >= 1280 || by >= 800 || bx + bw < 0 || by + bh < 0 {
            prop_assert!(points.is_empty());
        }
    }
}

#[test]
fn compacted_schemas_keep_what_an_agent_needs() {
    let schema = json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "type": "object",
        "properties": {
            "frames": {"type": ["integer", "null"], "format": "uint32", "minimum": 0, "description": "Frames\n    to advance."},
            "speed": {"type": "number", "minimum": 0.5},
            // Properties named like keywords are names: kept.
            "format": {"type": ["string", "null"], "description": "html or markdown"},
            "minimum": {"type": "integer"},
        },
        "required": ["frames"],
    });
    let compact = fuzz::compact_schema(schema.as_object().unwrap());
    assert_eq!(
        Value::Object(compact),
        json!({
            "type": "object",
            "properties": {
                "frames": {"type": ["integer", "null"], "description": "Frames to advance."},
                "speed": {"type": "number", "minimum": 0.5},
                "format": {"type": ["string", "null"], "description": "html or markdown"},
                "minimum": {"type": "integer"},
            },
            "required": ["frames"],
        })
    );
}

#[test]
fn world_waits_name_one_value_and_a_comparable_operand() {
    let ok = |entity,
              component: Option<&str>,
              resource: Option<&str>,
              op: Option<&str>,
              equals: Option<Value>| {
        fuzz::plan_world_wait(
            entity,
            component.map(Into::into),
            resource.map(Into::into),
            Some(".x".into()),
            op.map(Into::into),
            equals,
        )
    };
    assert_eq!(
        ok(Some(7), Some("Transform"), None, None, Some(json!(1))),
        Ok(json!({"entity": 7, "component": "Transform", "path": ".x"}))
    );
    assert_eq!(
        ok(None, None, Some("Score"), Some("gte"), Some(json!(5))),
        Ok(json!({"resource": "Score", "path": ".x"}))
    );
    assert!(
        ok(Some(7), None, None, None, Some(json!(1))).is_err(),
        "an entity needs a component"
    );
    assert!(
        ok(Some(7), Some("T"), Some("R"), None, Some(json!(1))).is_err(),
        "one value"
    );
    assert!(
        ok(None, None, Some("Score"), None, None).is_err(),
        "needs equals"
    );
    assert!(
        ok(None, None, Some("Score"), Some("gt"), Some(json!("high"))).is_err(),
        "gt needs a number"
    );
    assert!(ok(None, None, Some("Score"), Some("zz"), Some(json!(1))).is_err());
}

// ---------------------------------------------------------------------------
// tools/call: unknown arguments
// ---------------------------------------------------------------------------

/// An independent Levenshtein: the full DP table.
fn levenshtein(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut table = vec![vec![0; b.len() + 1]; a.len() + 1];
    for (i, row) in table.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in table[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            table[i][j] = (table[i - 1][j] + 1)
                .min(table[i][j - 1] + 1)
                .min(table[i - 1][j - 1] + cost);
        }
    }
    table[a.len()][b.len()]
}

proptest! {
    #[test]
    fn edit_distance_matches_the_table(a in "[a-z_é]{0,12}", b in "[a-z_é]{0,12}") {
        prop_assert_eq!(fuzz::edit_distance(&a, &b), levenshtein(&a, &b));
    }

    /// A call is refused exactly when it passes a name the schema doesn't declare, and the
    /// message names every such argument and every declared one.
    #[test]
    fn unknown_arguments_are_exactly_the_undeclared_ones(
        declared in prop::collection::btree_set("[a-z_]{1,10}", 0..6),
        passed in prop::collection::btree_set("[a-z_]{1,10}", 0..6),
    ) {
        let properties: Map<String, Value> =
            declared.iter().map(|name| (name.clone(), json!({"type": "string"}))).collect();
        let schema = json!({"type": "object", "properties": properties});
        let args: Map<String, Value> = passed.iter().map(|name| (name.clone(), json!(1))).collect();
        let verdict = fuzz::unknown_arguments("tool", schema.as_object().unwrap(), &args);
        let unknown: Vec<&String> = passed.iter().filter(|name| !declared.contains(*name)).collect();
        prop_assert_eq!(verdict.is_some(), !unknown.is_empty());
        if let Some(message) = verdict {
            for name in unknown {
                prop_assert!(message.contains(&format!("`{name}`")), "{}", message);
            }
            for name in &declared {
                prop_assert!(message.contains(&format!("`{name}`")), "{}", message);
            }
        }
    }
}

#[test]
fn a_misspelt_argument_names_the_real_one() {
    let schema = json!({"type": "object", "properties": {
        "label": {}, "crop": {}, "max_dimension": {}, "debug_views": {}, "marks": {}
    }});
    let args = json!({"debug_view": ["physics"]});
    let message = fuzz::unknown_arguments(
        "screenshot",
        schema.as_object().unwrap(),
        args.as_object().unwrap(),
    )
    .unwrap();
    assert!(
        message
            .starts_with("screenshot: unknown argument `debug_view` — did you mean `debug_views`?"),
        "{message}"
    );
    // No arguments declared: any argument is refused, and nothing is suggested.
    let none = json!({"type": "object"});
    let message = fuzz::unknown_arguments(
        "utc_now",
        none.as_object().unwrap(),
        args.as_object().unwrap(),
    )
    .unwrap();
    assert!(
        message.ends_with("utc_now takes no arguments") && !message.contains("did you mean"),
        "{message}"
    );
    // Schemas that allow more, or that this can't read exactly, accept everything.
    for open in [
        json!({"type": "object", "properties": {}, "additionalProperties": true}),
        json!({"type": "object", "properties": {}, "additionalProperties": {"type": "number"}}),
        json!({"oneOf": [{"type": "object"}]}),
    ] {
        assert_eq!(
            fuzz::unknown_arguments("t", open.as_object().unwrap(), args.as_object().unwrap()),
            None,
            "{open}"
        );
    }
}
