//! Public primitives shared by the HTML and coach exporters. End-to-end tests for
//! the crate-private GUI entry points live alongside those functions (w7_k2).
use kovaaks_telemetry::{
    collector::sce_map_loader::is_valid_scenario_name,
    gui::settings::{ai_coach_dir_for_save_dir, scaffold_ai_coach_workspace},
    temp_util::{AtomicTempFile, StagingTempDir},
};
use std::{fs, io::Write};

#[test]
fn device_names_remain_invalid_with_extensions_and_mixed_case() {
    for device in [
        "CON", "NuL", "PrN", "AUX", "CONOUT$", "CONIN$", "CoM1", "LPT9", "com¹", "lpt²",
    ] {
        for suffix in ["", ".json", " .replay.json", ".html"] {
            assert!(!is_valid_scenario_name(&format!("{device}{suffix}")));
        }
    }
    for valid in ["Console", "COM10", "NUL_1.html", "训练🎯.json"] {
        assert!(is_valid_scenario_name(valid));
    }
}

#[test]
fn multibyte_component_mutations_reject_separators_controls_and_ads() {
    for i in 0..128 {
        let prefix = "靶🎯".repeat(i % 12);
        for bad in [
            '/', '\\', ':', '<', '>', '"', '|', '?', '*', '\0', '\n', '\r',
        ] {
            let name = format!("{prefix}run{i}{bad}..victim.json");
            assert!(!is_valid_scenario_name(&name));
        }
    }
    for bad in ["..", "run.json.", "run.json ", "C:\\temp", "../run.json"] {
        assert!(!is_valid_scenario_name(bad));
    }
    let limit = format!("{}a.json", "🎯".repeat(124));
    assert!(is_valid_scenario_name(&limit));
    assert!(!is_valid_scenario_name(&format!("xx{limit}")));
}

#[test]
fn concurrent_html_publishers_cannot_clobber_or_leave_temps() {
    let tmp = StagingTempDir::with_prefix("html-publish-").unwrap();
    let path = tmp.path().join("训练_123.html");
    let winners = std::thread::scope(|scope| {
        let writers: Vec<_> = (0..8)
            .map(|id| {
                let path = &path;
                scope.spawn(move || {
                    let mut file = AtomicTempFile::new_in(path.parent().unwrap()).unwrap();
                    let body = format!("<title>🎯{id}</title>").repeat(512);
                    file.file_mut().write_all(body.as_bytes()).unwrap();
                    match file.persist_noclobber(path) {
                        Ok(()) => Some(body),
                        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => None,
                        Err(e) => panic!("{e}"),
                    }
                })
            })
            .collect();
        writers
            .into_iter()
            .filter_map(|w| w.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert_eq!(winners, [fs::read_to_string(path).unwrap()]);
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 1);
}

#[test]
fn scaffold_does_not_reset_damaged_history_before_export_validation() {
    let tmp = StagingTempDir::with_prefix("coach-recovery-").unwrap();
    let coach = ai_coach_dir_for_save_dir(tmp.path());
    let paths = [
        "state/coach_state.json",
        "state/training_goals.json",
        "state/.export-pending-v1.json",
        "exported_sessions/manifest.json",
    ];
    for bytes in [&b""[..], b"{", b"\xff", br#"{"schema_version":999}"#] {
        for name in paths {
            let path = coach.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }
        scaffold_ai_coach_workspace(tmp.path()).unwrap();
        for name in paths {
            assert_eq!(fs::read(coach.join(name)).unwrap(), bytes);
        }
    }
}
