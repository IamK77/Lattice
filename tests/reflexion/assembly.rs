use super::*;

#[test]
fn complete_assembly_selects_reflexion_without_replacing_services_or_the_default() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = config(dir.path());
    let verdict =
        json!({"verdict":"accept","basis":"reasoned","evidence":[],"reflection":"","message":""});
    cfg.scripted =
        Some(json!({"script":[text("A plain explanation"), text(&verdict.to_string())]}));
    let mut document = preset::assembly_document(&cfg).unwrap();
    assert_eq!(
        document["assembly"]["instances"]["loop"]["component"],
        "minimal-loop"
    );
    document["assembly"]["instances"]["loop"]["component"] = json!(rl::NAME);
    document["assembly"]["instances"]["loop"]["config"]["maxRepairs"] = json!(1);
    document["assembly"]["instances"]["loop"]["config"]["maxSteps"] = json!(8);
    let path = dir.path().join("assembly.json");
    std::fs::write(&path, serde_json::to_vec(&document).unwrap()).unwrap();
    cfg.assembly = Some(path.clone());
    let (registry, mut factories, selected) = preset::standard(&cfg).unwrap();
    assert_eq!(
        serde_json::to_value(&selected.wires).unwrap(),
        document["assembly"]["wires"]
    );
    assert_eq!(selected.instances["loop"].component, rl::NAME);
    let mut kernel = Kernel::start(
        &selected,
        &registry,
        &mut factories,
        KernelOptions::default(),
    )
    .unwrap();
    input(&mut kernel, "Explain this without changing anything");
    let events = settle(&mut kernel);
    assert_eq!(asks(&events).len(), 2);
    assert_eq!(replies(&events).len(), 1);
    assert_eq!(replies(&events)[0].payload["text"], "A plain explanation");
    assert_eq!(
        replies(&events)[0].payload["verification"]["basis"],
        "reasoned"
    );
    assert!(events
        .iter()
        .filter(|e| e.source == "model" && e.event_type == ce::MODEL_CALL_COMPLETED)
        .all(|e| e.payload.get("presentation").is_some() && e.payload.get("purpose").is_none()));
    kernel.shutdown();

    document["assembly"]["instances"]["loop"]["config"]["maxSteps"] = json!(1);
    std::fs::write(&path, serde_json::to_vec(&document).unwrap()).unwrap();
    let problem = preset::standard(&cfg)
        .err()
        .expect("invalid limit must reject startup");
    assert!(
        problem.contains("instance loop") && problem.contains("maxSteps"),
        "{problem}"
    );
    cfg.assembly = None;
    let (_, _, default) = preset::standard(&cfg).unwrap();
    assert_eq!(default.instances["loop"].component, "minimal-loop");
}
