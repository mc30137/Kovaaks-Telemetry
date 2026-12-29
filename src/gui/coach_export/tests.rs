    use super::*;
    use super::export_io::{export_sessions_for_web_ai, export_sessions_to_ai_coach};
    use super::models::PrescribedScenarioItem;
    use super::token_estimate::estimate_single_entry_tokens_fast;

    fn temp_dir_for_test(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "kw_coach_export_{}_{}_{}",
            tag,
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn mk_entry(dir: &Path, day: &str, file_name: &str, scenario: &str) -> SessionSummaryEntry {
        let day_dir = dir.join("sessions").join(day);
        fs::create_dir_all(&day_dir).unwrap();
        let file_path = day_dir.join(file_name);
        let mut rep = AiCoachSessionReport {
            schema_version: "1.0.0".to_string(),
            ..Default::default()
        };
        rep.session_meta.scenario_name = scenario.to_string();
        rep.session_meta.timestamp_utc = format!("{}T12:00:00Z", day);
        rep.session_meta.duration_sec = 60.0;
        rep.accuracy_heatmap.coordinate_system =
            "view_aligned_target_plane_normalized_uv".to_string();
        fs::write(&file_path, serde_json::to_string(&rep).unwrap()).unwrap();

        SessionSummaryEntry {
            goal_evidence: None,
            path: file_path,
            file_name: file_name.to_string(),
            scenario_name: scenario.to_string(),
            scenario_hash: "h1".to_string(),
            timestamp_utc: format!("{}T12:00:00Z", day),
            epoch_ms: 1_795_891_200_000,
            date_label: format!("{} 12:00", day),
            date_day: day.to_string(),
            category: ScenarioCategory::Static,
            coordinate_system: "view_aligned_target_plane_normalized_uv".to_string(),
            is_backfill: false,
            is_synthetic: false,
            is_empty_run: false,
            is_incomplete: false,
            had_pause: false,
            score_known: true,
            official_score: 100.0,
            accuracy_pct: 91.5,
            kills_total: 90,
            avg_ttk_ms: 420.0,
            on_target_initial_pct: 70.0,
            overshoot_pct: 12.0,
            ldlj: -4.2,
            path_eff_pct: 94.0,
            max_on_target_streak_ms: 0.0,
            sector_settings: None,
            modified_epoch_secs: 0,
            duration_sec: 60.0,
            cm_per_360: None,
        }
    }

    #[test]
    fn test_coach_status_distinguishes_unexported_exported_analyzed_and_array_format() {
        let save_dir = temp_dir_for_test("status");
        let e1 = mk_entry(&save_dir, "2026-11-28", "run1.json", "Tile Frenzy");
        let e2 = mk_entry(&save_dir, "2026-11-28", "run2.json", "Tile Frenzy");
        let e3 = mk_entry(&save_dir, "2026-11-28", "run3.json", "Tile Frenzy");

        let coach_dir = ai_coach_dir_for_save_dir(&save_dir);
        fs::create_dir_all(coach_dir.join("state")).unwrap();
        // run2 的导出副本必须真实落盘：账本与磁盘对账后，无副本的条目会被剔除为「未导出」
        let exported_day = coach_dir.join("exported_sessions").join("2026-11-28");
        fs::create_dir_all(&exported_day).unwrap();
        fs::write(exported_day.join("run2.json"), "{}").unwrap();
        fs::write(
            coach_dir.join("state").join("coach_state.json"),
            r#"{
                "schema_version": 1,
                "exported": {
                    "2026-11-28/run2.json": { "scenario_name": "Tile Frenzy" }
                },
                "analyzed": ["2026-11-28/run3.json"]
            }"#,
        )
        .unwrap();

        let state = load_coach_state(&coach_dir);
        assert_eq!(
            CoachSessionIndex::new(&state).status(&e1),
            CoachSessionStatus::NotExported
        );
        assert_eq!(
            CoachSessionIndex::new(&state).status(&e2),
            CoachSessionStatus::Exported
        );
        assert_eq!(
            CoachSessionIndex::new(&state).status(&e3),
            CoachSessionStatus::Analyzed
        );

        let _ = fs::remove_dir_all(&save_dir);
    }

    #[test]
    fn coach_index_preserves_legacy_names_and_analyzed_precedence() {
        let save_dir = temp_dir_for_test("ledger_index");
        let dated = mk_entry(
            &save_dir,
            "2026-11-28",
            "exact.json",
            "1wall 6targets small",
        );
        let bare = mk_entry(&save_dir, "2026-11-28", "bare.json", "VT Pasu Novice S5");
        let alias = mk_entry(&save_dir, "2026-11-28", "alias.json", "VT Pasu Novice S5");
        let exported = mk_entry(&save_dir, "2026-11-28", "export.json", "VT Pasu Novice S5");
        let missing = mk_entry(&save_dir, "2026-11-28", "missing.json", "VT Pasu Novice S5");
        let mut state = CoachStateFile::default();
        for (key, summary) in [
            ("2026-11-28/exact.json", "dated"),
            ("exact.json", "bare fallback"),
            ("exported_sessions/exact.json", "path fallback"),
            ("bare.json", "bare"),
            (r"  legacy\2026-11-27\alias.json  ", "first legacy key"),
            (
                "exported_sessions/2026-11-28/alias.json",
                "second legacy key",
            ),
        ] {
            state.analyzed.insert(
                key.into(),
                AnalyzedRecord {
                    summary: summary.into(),
                    ..Default::default()
                },
            );
        }
        state
            .exported
            .insert(canonical_session_key(&alias), ExportedRecord::default());
        state.exported.insert(
            r"  exported_sessions\export.json  ".into(),
            ExportedRecord::default(),
        );
        let ledger = CoachSessionIndex::new(&state);
        for (entry, summary) in [
            (&dated, "dated"),
            (&bare, "bare"),
            (&alias, "second legacy key"),
        ] {
            let (status, record) = ledger.status_and_note(entry);
            assert_eq!(status, CoachSessionStatus::Analyzed);
            assert_eq!(record.unwrap().summary, summary);
        }
        assert_eq!(ledger.status(&exported), CoachSessionStatus::Exported);
        assert!(ledger.is_pending(&missing));
        let _ = fs::remove_dir_all(&save_dir);
    }

    #[test]
    fn dated_runs_do_not_share_status_or_manifest_notes_across_days() {
        let tmp = crate::temp_util::StagingTempDir::with_prefix("kw-ledger-days-").unwrap();
        let first = mk_entry(tmp.path(), "2026-11-27", "run.json", "Pasu");
        let second = mk_entry(tmp.path(), "2026-11-28", "run.json", "Pasu");
        let coach = ai_coach_dir_for_save_dir(tmp.path());
        fs::create_dir_all(coach.join("state")).unwrap();
        fs::write(
            coach.join("state/coach_state.json"),
            r#"{"analyzed":{"2026-11-27/run.json":"yesterday"}}"#,
        ).unwrap();
        let state = load_coach_state(&coach);
        let index = CoachSessionIndex::new(&state);
        assert_eq!(index.status(&first), CoachSessionStatus::Analyzed);
        assert!(index.is_pending(&second));

        let dir = export_sessions_to_ai_coach_with_tier(
            tmp.path(), &[&first, &second], AiReplayDetailTier::Tier1Summary, UiLang::Zh,
        ).unwrap().target_dir;
        let manifest: Value = serde_json::from_slice(&fs::read(dir.join("manifest.json")).unwrap()).unwrap();
        let rows = manifest["sessions"].as_array().unwrap();
        assert_eq!(rows[0]["session_key"], canonical_session_key(&second));
        assert_eq!(rows[0]["analyzed"], false);
        assert_eq!(rows[0]["summary"], "");
        assert_eq!(rows[1]["summary"], "yesterday");
        fs::remove_file(dir.join(canonical_session_key(&second))).unwrap();
        let state = load_coach_state(&coach);
        assert!(!state.exported.contains_key(&canonical_session_key(&second)));
        assert!(CoachSessionIndex::new(&state).is_pending(&second));

        // 旧账本只有文件名作为键，日期仍保存在副本路径中。
        fs::write(
            coach.join("state/coach_state.json"),
            r#"{"exported":{"run.json":"exported_sessions/2026-11-27/run.json"}}"#,
        )
        .unwrap();
        let state = load_coach_state(&coach);
        let index = CoachSessionIndex::new(&state);
        assert_eq!(index.status(&first), CoachSessionStatus::Exported);
        assert!(index.is_pending(&second));
    }

    #[test]
    fn test_coach_ledger_lock_excludes_other_writers_and_releases_on_drop() {
        let dir = temp_dir_for_test("ledger_lock");
        let guard = lock_coach_ledger(&dir).unwrap();
        assert!(lock_coach_ledger(&dir).is_err());
        drop(guard);
        drop(lock_coach_ledger(&dir).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_coach_ledger_corruption_blocks_export_without_replacing_history() {
        let save_dir = temp_dir_for_test("ledger_invalid");
        let coach_dir = ai_coach_dir_for_save_dir(&save_dir);
        fs::create_dir_all(coach_dir.join("state")).unwrap();
        let ledger = coach_dir.join("state").join("coach_state.json");
        for raw in ["{", "[]", r#"{"analyzed":"bad"}"#, r#"{"active_prescription":"bad"}"#, r#"{"schema_version":99,"analyzed":{}}"#] {
            fs::write(&ledger, raw).unwrap();
            assert!(export_sessions_to_ai_coach_with_tier(
                &save_dir, &[], AiReplayDetailTier::Tier1Summary, UiLang::Zh,
            ).is_err());
            assert_eq!(fs::read_to_string(&ledger).unwrap(), raw);
        }
        fs::write(&ledger, "\u{feff}{\"analyzed\":[\"old.json\"]}").unwrap();
        assert!(coach_state_for_write(&coach_dir).unwrap().analyzed.contains_key("old.json"));
        let _ = fs::remove_dir_all(&save_dir);
    }

    #[test]
    fn coach_export_write_preserves_user_extensions_and_legacy_history() {
        let dir = temp_dir_for_test("ledger_custom");
        let path = ai_coach_dir_for_save_dir(&dir).join("state/coach_state.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let raw = serde_json::json!({"schema_version":1,"player_custom":{"a":[1,2]},
            "analyzed":[{"file_name":"old.json","summary":"kept","user_note":{"x":true}}],
            "active_prescription":{"playlist_name":"old","extra":"custom","items":[]},
            "prescription_history":[{"custom":9}]});
        fs::write(&path, raw.to_string()).unwrap();
        export_sessions_to_ai_coach_with_tier(&dir,&[],AiReplayDetailTier::Tier1Summary,UiLang::Zh).unwrap();
        let result: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(result["player_custom"],raw["player_custom"]);
        assert_eq!(result["prescription_history"],raw["prescription_history"]);
        assert_eq!(result["active_prescription"],raw["active_prescription"]);
        assert_eq!(result["analyzed"]["old.json"]["user_note"]["x"],true);
        assert_eq!(result["analyzed"]["old.json"]["summary"],"kept");
        assert!(path.parent().unwrap().join("legacy_backups").is_dir());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn test_load_coach_state_drops_exported_without_file_but_keeps_analyzed() {
        let save_dir = temp_dir_for_test("ledger_reconcile");
        let coach_dir = ai_coach_dir_for_save_dir(&save_dir);
        let exported_day = coach_dir.join("exported_sessions").join("2026-11-28");
        fs::create_dir_all(coach_dir.join("state")).unwrap();
        fs::create_dir_all(&exported_day).unwrap();
        fs::write(exported_day.join("run2.json"), "{}").unwrap();
        fs::write(
            coach_dir.join("state").join("coach_state.json"),
            r#"{
                "schema_version": 1,
                "exported": {
                    "2026-11-28/run2.json": { "scenario_name": "Tile Frenzy" },
                    "2026-11-28/run3.json": { "scenario_name": "Tile Frenzy" }
                },
                "analyzed": {
                    "2026-11-28/run3.json": { "analyzed_at": "2026-11-28T18:00:00Z", "summary": "ok" }
                }
            }"#,
        )
        .unwrap();

        let state = load_coach_state(&coach_dir);
        assert!(
            state.exported.contains_key("2026-11-28/run2.json"),
            "磁盘上仍有副本的导出记录必须保留"
        );
        assert!(
            !state.exported.contains_key("2026-11-28/run3.json"),
            "副本已被清理的导出记录必须从账本剔除，避免界面误报「已导出」"
        );
        assert!(
            state.analyzed.contains_key("2026-11-28/run3.json"),
            "已分析历史属于持久记录，不得因导出副本缺失被撤销"
        );

        let _ = fs::remove_dir_all(&save_dir);
    }

    // 模拟关机后看到的两种持久状态。日期不同、文件同名，不能借用另一天的清单行。
    #[test]
    fn partial_export_stays_selectable_until_one_click_retry_reconciles_indexes() {
        for (ledger_was_written, manifest_was_written) in [(false, false), (true, false), (false, true)] {
            let tmp = crate::temp_util::StagingTempDir::with_prefix("kw-incomplete-export-").unwrap();
            let first = mk_entry(tmp.path(), "2026-11-27", "run.json", "Pasu");
            let next = mk_entry(tmp.path(), "2026-11-28", "run.json", "Pasu");
            let original = fs::read(&next.path).unwrap();
            let coach = ai_coach_dir_for_save_dir(tmp.path());
            let manifest = coach.join("exported_sessions/manifest.json");
            let ledger = coach.join("state/coach_state.json");
            export_sessions_to_ai_coach(tmp.path(), &[&first]).unwrap();
            let old_manifest = fs::read(&manifest).unwrap();
            let old_ledger = fs::read(&ledger).unwrap();
            export_sessions_to_ai_coach(tmp.path(), &[&next]).unwrap();
            if !manifest_was_written {
                fs::write(&manifest, old_manifest).unwrap();
            }
            if !ledger_was_written {
                fs::write(&ledger, old_ledger).unwrap();
            }
            assert!(coach.join("exported_sessions").join(canonical_session_key(&next)).is_file());
            let state = load_coach_state(&coach);
            let index = CoachSessionIndex::new(&state);
            assert_eq!(index.status(&first), CoachSessionStatus::Exported);
            let retry: Vec<_> = [&first, &next].into_iter().filter(|s| index.is_pending(s)).collect();
            assert_eq!(retry.len(), 1);
            assert_eq!(canonical_session_key(retry[0]), canonical_session_key(&next));
            export_sessions_to_ai_coach(tmp.path(), &retry).unwrap();
            let state = load_coach_state(&coach);
            assert!(!CoachSessionIndex::new(&state).is_pending(&next));
            let rows: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
            assert_eq!(rows["sessions"].as_array().unwrap().len(), 2);
            assert_eq!(state.exported.len(), 2);
            assert_eq!(fs::read(&next.path).unwrap(), original);
        }
    }

    #[cfg(windows)]
    #[test]
    fn denied_metadata_replace_does_not_hide_a_retryable_export() {
        use std::os::windows::fs::OpenOptionsExt;

        for blocked in ["state/coach_state.json", "exported_sessions/manifest.json"] {
            let tmp = crate::temp_util::StagingTempDir::with_prefix("kw-denied-export-").unwrap();
            let entry = mk_entry(tmp.path(), "2026-11-28", "run.json", "Pasu");
            let original = fs::read(&entry.path).unwrap();
            scaffold_ai_coach_workspace(tmp.path()).unwrap();
            let coach = ai_coach_dir_for_save_dir(tmp.path());
            // 保留读写共享但拒绝删除共享，故读取与原子写暂存成功，替换指定目标必失败。
            let lock = fs::OpenOptions::new().read(true).share_mode(3).open(coach.join(blocked)).unwrap();
            let err = export_sessions_to_ai_coach(tmp.path(), &[&entry]).unwrap_err();
            assert!(err.contains(if blocked.starts_with("state/") { "账本" } else { "manifest.json" }), "{err}");
            assert!(CoachSessionIndex::new(&load_coach_state(&coach)).is_pending(&entry));
            drop(lock);
            assert_eq!(export_sessions_to_ai_coach(tmp.path(), &[&entry]).unwrap().exported_count, 1);
            let state = load_coach_state(&coach);
            assert_eq!(CoachSessionIndex::new(&state).status(&entry), CoachSessionStatus::Exported);
            assert_eq!(state.exported.len(), 1);
            assert_eq!(fs::read(&entry.path).unwrap(), original);
        }
    }

    // 已有旧档位的两份收据描述的是旧副本，不能被误认为重导已完成。
    #[cfg(windows)]
    #[test]
    fn failed_reexport_does_not_reuse_old_receipt_after_an_unrelated_export() {
        use std::os::windows::fs::OpenOptionsExt;
        let temp = crate::temp_util::StagingTempDir::with_prefix("kw-retier-").unwrap();
        let root = temp.path();
        let entry = mk_entry(root, "2026-11-27", "same.json", "Pasu");
        let other = mk_entry(root, "2026-11-28", "same.json", "Pasu");
        let coach = ai_coach_dir_for_save_dir(root);
        let key = canonical_session_key(&entry);
        let original = fs::read(&entry.path).unwrap();
        let export = |rows: &[&SessionSummaryEntry], tier| {
            export_sessions_to_ai_coach_with_tier(root, rows, tier, UiLang::Zh)
        };
        export(&[&entry], AiReplayDetailTier::Tier1Summary).unwrap();
        let held = fs::OpenOptions::new().read(true).share_mode(3)
            .open(coach.join("state/coach_state.json")).unwrap();
        let err = export(&[&entry], AiReplayDetailTier::Tier2KeyReplay).unwrap_err();
        assert!(err.contains("账本"), "{err}");
        drop(held);
        assert!(CoachSessionIndex::new(&load_coach_state(&coach)).is_pending(&entry));
        export(&[&other], AiReplayDetailTier::Tier1Summary).unwrap();
        let state = load_coach_state(&coach);
        let index = CoachSessionIndex::new(&state);
        assert!(index.is_pending(&entry));
        assert_eq!(index.status(&other), CoachSessionStatus::Exported);
        export(&[&entry], AiReplayDetailTier::Tier2KeyReplay).unwrap();
        let state = load_coach_state(&coach);
        assert_eq!(state.exported.len(), 2);
        assert_eq!(state.exported[&key].replay_tier.as_deref(), Some("L2"));
        assert!(!coach.join("state/.export-pending-v1.json").exists());
        assert_eq!(CoachSessionIndex::new(&state).status(&entry), CoachSessionStatus::Exported);
        assert_eq!(fs::read(&entry.path).unwrap(), original);
    }

    #[test]
    fn deleting_a_failed_export_only_clears_its_own_pending_key() {
        let tmp = crate::temp_util::StagingTempDir::with_prefix("kw-delete-pending-").unwrap();
        let a = mk_entry(tmp.path(), "2026-11-27", "same.json", "Pasu");
        let b = mk_entry(tmp.path(), "2026-11-28", "same.json", "Pasu");
        let coach = ai_coach_dir_for_save_dir(tmp.path());
        scaffold_ai_coach_workspace(tmp.path()).unwrap();
        let keys = [canonical_session_key(&a), canonical_session_key(&b)].into_iter().collect();
        super::ledger::store_pending_export_keys(&coach, &keys).unwrap();
        delete_sessions_from_ai_coach(tmp.path(), &[&a]).unwrap();
        assert!(b.path.exists());
        let left = super::ledger::pending_export_keys(&coach).unwrap();
        assert_eq!(left, [canonical_session_key(&b)].into_iter().collect());
    }

    #[test]
    fn test_export_batch_and_one_click_unexported_skips_exported_and_analyzed() {
        let save_dir = temp_dir_for_test("export");
        let e1 = mk_entry(&save_dir, "2026-11-28", "run1.json", "1wall 6targets small");
        let e2 = mk_entry(&save_dir, "2026-11-28", "run2.json", "Smoothbot Voltaic Easy");
        let e3 = mk_entry(&save_dir, "2026-11-28", "run3.json", "VT Pasu Novice S5");
        let all = [e1.clone(), e2.clone(), e3.clone()];

        // 预先把 run3 标记为已分析（同时落盘其导出副本，避免被账本与磁盘对账剔除）
        let coach_dir = ai_coach_dir_for_save_dir(&save_dir);
        fs::create_dir_all(coach_dir.join("state")).unwrap();
        let exported_day = coach_dir.join("exported_sessions").join("2026-11-28");
        fs::create_dir_all(&exported_day).unwrap();
        fs::write(exported_day.join("run3.json"), "{}").unwrap();
        fs::write(
            coach_dir.join("state").join("coach_state.json"),
            r#"{
                "schema_version": 1,
                "exported": {
                    "2026-11-28/run3.json": { "scenario_name": "VT Pasu Novice S5" }
                },
                "analyzed": {
                    "2026-11-28/run3.json": { "analyzed_at": "2026-11-28T18:00:00Z", "summary": "ok" }
                }
            }"#,
        )
        .unwrap();

        // 导出勾选的 e1
        let res1 = export_sessions_to_ai_coach(&save_dir, &[&e1]).expect("导出 run1 应成功");
        assert_eq!(res1.exported_count, 1);
        assert!(coach_dir
            .join("exported_sessions")
            .join("2026-11-28")
            .join("run1.json")
            .is_file());

        // 此时未导出且未分析只剩下 e2（e1=已导出, e3=已分析）
        let state_after_1 = load_coach_state(&coach_dir);
        assert_eq!(
            CoachSessionIndex::new(&state_after_1).status(&e1),
            CoachSessionStatus::Exported
        );
        assert_eq!(
            CoachSessionIndex::new(&state_after_1).status(&e3),
            CoachSessionStatus::Analyzed
        );
        let ledger = CoachSessionIndex::new(&state_after_1);
        let pending: Vec<_> = all.iter().filter(|entry| ledger.is_pending(entry)).collect();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].file_name, "run2.json");

        // 一键导出剩余未导出对局，且保留原有的 analyzed 标记
        let res2 = export_sessions_to_ai_coach(&save_dir, &pending).expect("一键导出应成功");
        assert_eq!(res2.exported_count, 1);
        let state_final = load_coach_state(&coach_dir);
        assert_eq!(
            CoachSessionIndex::new(&state_final).status(&e2),
            CoachSessionStatus::Exported
        );
        assert_eq!(
            CoachSessionIndex::new(&state_final).status(&e3),
            CoachSessionStatus::Analyzed
        );

        let manifest_raw =
            fs::read_to_string(coach_dir.join("exported_sessions").join("manifest.json")).unwrap();
        assert!(manifest_raw.contains("run1.json"));
        assert!(manifest_raw.contains("run2.json"));
        assert!(manifest_raw.contains("\"analyzed\": true"));

        let _ = fs::remove_dir_all(&save_dir);
    }

    #[test]
    fn test_exported_ai_coach_json_contains_no_in_app_scores() {
        use crate::types::{AiCoachSessionReport, SensitivityMeta, SessionMeta};

        let save_dir = temp_dir_for_test("no_scores");
        let entry = mk_entry(
            &save_dir,
            "2026-11-28",
            "flick_clean_1795857000.json",
            "1wall 6targets small",
        );

        let report = AiCoachSessionReport {
            schema_version: "3.0".to_string(),
            session_meta: SessionMeta {
                scenario_name: "1wall 6targets small".to_string(),
                timestamp_utc: "2026-11-28T18:30:00Z".to_string(),
                duration_sec: 60.0,
                sensitivity: Some(SensitivityMeta {
                    dpi: 800,
                    horizontal_sens: 0.35,
                    sens_scale: "valorant".to_string(),
                    cm_per_360: 46.65,
                    source: "manual_settings".to_string(),
                    ..Default::default()
                }),
                ..Default::default()
            },
            ..Default::default()
        };
        fs::write(&entry.path, serde_json::to_string_pretty(&report).unwrap()).unwrap();

        let res = export_sessions_to_ai_coach(&save_dir, &[&entry]).expect("导出应成功");
        assert_eq!(res.exported_count, 1);

        let exported_json = fs::read_to_string(
            ai_coach_dir_for_save_dir(&save_dir)
                .join("exported_sessions")
                .join("2026-11-28")
                .join("flick_clean_1795857000.json"),
        )
        .unwrap();
        let manifest_json = fs::read_to_string(
            ai_coach_dir_for_save_dir(&save_dir)
                .join("exported_sessions")
                .join("manifest.json"),
        )
        .unwrap();

        // 保留纯客观物理参数
        assert!(exported_json.contains("\"cm_per_360\": 46.65"));
        // 严格验证不混入任何应用内评分、评级、紧张度指数或教练主观评价
        for forbidden in [
            "overall_score",
            "overall_grade",
            "tension_index",
            "segment_tension",
            "score_items",
            "coach_feedback",
            "recommended_sens",
            "next_session_goal",
            "local_insights",
        ] {
            assert!(
                !exported_json.contains(forbidden),
                "导出 JSON 不得包含主观评分字段: {}",
                forbidden
            );
            assert!(
                !manifest_json.contains(forbidden),
                "manifest.json 不得包含主观评分字段: {}",
                forbidden
            );
        }

        let _ = fs::remove_dir_all(&save_dir);
    }

    #[test]
    fn test_export_sessions_for_web_ai_all_four_formats_and_no_in_app_scores() {
        use crate::types::{
            AccuracyHeatmap, IntegrityCheck, OverallSummary, SensitivityMeta, SessionMeta,
            TrackingAnalysis,
        };

        let save_dir = temp_dir_for_test("web_ai_all_formats");
        let e1 = mk_entry(
            &save_dir,
            "2026-11-29",
            "tile_frenzy_web_1.json",
            "Tile Frenzy",
        );
        let e2 = mk_entry(
            &save_dir,
            "2026-11-29",
            "whisphere_web_2.json",
            "Whisphere Viscose Easier",
        );

        let r1 = AiCoachSessionReport {
            schema_version: "3.0".to_string(),
            session_meta: SessionMeta {
                scenario_name: "Tile Frenzy".to_string(),
                timestamp_utc: "2026-11-29T05:10:00Z".to_string(),
                duration_sec: 60.0,
                fov_horizontal: 103.0,
                integrity_check: IntegrityCheck {
                    perf_file_matched: true,
                    official_shots_fired: 100,
                    telemetry_shots_fired: 100,
                    official_shots_hit: 93,
                    telemetry_shots_hit: 93,
                    official_score: 93.1,
                    ..Default::default()
                },
                sensitivity: Some(SensitivityMeta {
                    dpi: 1600,
                    horizontal_sens: 0.45,
                    sens_scale: "valorant".to_string(),
                    cm_per_360: 45.36,
                    source: "manual_settings".to_string(),
                    ..Default::default()
                }),
                ..Default::default()
            },
            overall_summary: OverallSummary {
                accuracy_pct: 93.0,
                kills_total: 93,
                avg_ttk_ms: 276.0,
                median_ttk_ms: 270.0,
                p90_ttk_ms: 340.0,
            },
            accuracy_heatmap: AccuracyHeatmap {
                coordinate_system: "view_aligned_target_plane_normalized_uv".to_string(),
                ..Default::default()
            },
            ..Default::default()
        };
        let r2 = AiCoachSessionReport {
            schema_version: "3.0".to_string(),
            session_meta: SessionMeta {
                scenario_name: "Whisphere Viscose Easier".to_string(),
                timestamp_utc: "2026-11-29T05:20:00Z".to_string(),
                duration_sec: 60.0,
                fov_horizontal: 103.0,
                integrity_check: IntegrityCheck {
                    perf_file_matched: true,
                    official_score: 13200.0,
                    ..Default::default()
                },
                ..Default::default()
            },
            overall_summary: OverallSummary {
                accuracy_pct: 44.5,
                kills_total: 0,
                ..Default::default()
            },
            accuracy_heatmap: AccuracyHeatmap {
                coordinate_system: "view_aligned_target_plane_normalized_uv".to_string(),
                ..Default::default()
            },
            tracking_analysis: TrackingAnalysis {
                applicable: true,
                velocity_gain_mean: 1.08,
                velocity_gain_p25_p75: Some([0.92, 1.24]),
                reversal_reaction_latency_ms_avg: 122.0,
                steady_state_rmse_deg: 2.75,
                time_on_target_pct: 44.5,
                ..Default::default()
            },
            is_beam_tracking_session: true,
            ..Default::default()
        };

        fs::write(&e1.path, serde_json::to_string_pretty(&r1).unwrap()).unwrap();
        fs::write(&e2.path, serde_json::to_string_pretty(&r2).unwrap()).unwrap();

        let entries = [&e1, &e2];
        for fmt in WebAiExportFormat::ALL {
            let res = export_sessions_for_web_ai(&save_dir, &entries, fmt, UiLang::Zh)
                .expect("网页端 AI 导出应成功");
            assert_eq!(res.exported_count, 2);
            assert_eq!(res.skipped_count, 0);
            assert!(res.output_file.is_file());
            assert_eq!(
                res.output_file.extension().and_then(|s| s.to_str()),
                Some(fmt.extension())
            );

            let content = fs::read_to_string(&res.output_file).unwrap();
            assert!(content.contains("Tile Frenzy"));
            assert!(content.contains("Whisphere Viscose Easier"));

            match fmt {
                WebAiExportFormat::MarkdownPrompt | WebAiExportFormat::TxtSummary => {
                    assert!(content.contains("45.36 cm/360"));
                    assert!(content.contains("On-Target 44.5%"));
                }
                WebAiExportFormat::CombinedJson => {
                    let parsed: Value = serde_json::from_str(&content).unwrap();
                    assert_eq!(parsed["session_count"], 2);
                    assert_eq!(parsed["objective_only"], true);
                    assert_eq!(parsed["replay_detail_tier"], "L2");
                    assert_eq!(parsed["sessions"].as_array().unwrap().len(), 2);
                }
                WebAiExportFormat::CsvSummary => {
                    assert!(content.starts_with('\u{FEFF}'));
                    let non_empty_lines: Vec<&str> = content.lines().collect();
                    assert_eq!(non_empty_lines.len(), 3);
                }
            }

            for forbidden in [
                "overall_score",
                "overall_grade",
                "tension_index",
                "segment_tension",
                "score_items",
                "coach_feedback",
                "recommended_sens",
                "next_session_goal",
                "local_insights",
            ] {
                assert!(
                    !content.contains(forbidden),
                    "网页端导出 {:?} 不得包含主观评分字段: {}",
                    fmt,
                    forbidden
                );
            }
        }

        // 验证不会误改动本地 Agent 的 state/coach_state.json
        assert!(!ai_coach_dir_for_save_dir(&save_dir)
            .join("state")
            .join("coach_state.json")
            .exists());

        let _ = fs::remove_dir_all(&save_dir);
    }

    /// 回归：AI 教练双栏页面在宽屏与窄屏、中英文下均应正常渲染且不崩溃；
    /// 按 Escape 不退出主页面；点击左侧对局行主体区域应切换选中状态。
    #[test]
    fn ai_coach_page_renders_sidebar_and_workspace_and_toggles_selection() {
        let save_dir = temp_dir_for_test("ai_coach_page_layout");
        let e1 = mk_entry(&save_dir, "2026-12-01", "page_1.json", "1wall 6targets small");
        let sessions = vec![e1];

        for (lang, width, height) in [
            (UiLang::Zh, 1360.0, 840.0),
            (UiLang::En, 960.0, 680.0),
        ] {
            let ctx = egui::Context::default();
            crate::gui::theme::configure_visuals_and_fonts(&ctx);
            let mut page = CoachExportPage::default();
            let screen = egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(width, height));
            let mut action = CoachPageAction::None;
            let out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ctx| {
                    action = page.render_page(ctx, lang, &save_dir, &sessions);
                },
            );
            assert_eq!(action, CoachPageAction::None);
            assert!(!out.shapes.is_empty());
        }

        // 验证无子弹窗时按 Escape 不会关闭主页面，且点击行主体区域会切换勾选状态
        let ctx = egui::Context::default();
        let mut page = CoachExportPage::default();
        let screen = egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1360.0, 840.0));
        for _ in 0..2 {
            let mut raw = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            raw.events.push(egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Default::default(),
            });
            let mut action = CoachPageAction::None;
            let _ = ctx.run(raw, |ctx| {
                action = page.render_page(ctx, UiLang::Zh, &save_dir, &sessions);
            });
            assert_eq!(action, CoachPageAction::None);
        }

        let body_center = page
            .last_row_body_rect
            .expect("左侧对局卡片应记录行主体可点击区域")
            .center();
        let mut raw_press = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        raw_press.events.push(egui::Event::PointerMoved(body_center));
        raw_press.events.push(egui::Event::PointerButton {
            pos: body_center,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Default::default(),
        });
        let _ = ctx.run(raw_press, |ctx| {
            let _ = page.render_page(ctx, UiLang::Zh, &save_dir, &sessions);
        });

        let mut raw_release = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        raw_release
            .events
            .push(egui::Event::PointerMoved(body_center));
        raw_release.events.push(egui::Event::PointerButton {
            pos: body_center,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Default::default(),
        });
        let _ = ctx.run(raw_release, |ctx| {
            let _ = page.render_page(ctx, UiLang::Zh, &save_dir, &sessions);
        });
        assert_eq!(
            page.selected_keys.len(),
            1,
            "点击左侧对局行主体应选中该局"
        );

        let _ = fs::remove_dir_all(&save_dir);
    }

    #[test]
    fn coach_compact_queue_and_workspace_share_selection() {
        let dir=temp_dir_for_test("coach_compact");
        let sessions=vec![mk_entry(&dir,"2026-12-01","compact.json","Pasu")];
        let ctx=egui::Context::default();
        crate::gui::theme::configure_visuals_and_fonts(&ctx);
        let mut page=CoachExportPage::default();
        let screen=egui::Rect::from_min_size(Pos2::ZERO,Vec2::new(540.0,505.0));
        let frame=|page:&mut CoachExportPage,events| ctx.run(egui::RawInput{screen_rect:Some(screen),events,..Default::default()},
            |ctx| { let _=page.render_page(ctx,UiLang::En,&dir,&sessions); });
        let _=frame(&mut page,Vec::new());
        assert!(page.last_row_body_rect.is_none(),"workspace is single-pane by default");
        page.compact_show_queue=true;
        for _ in 0..2 { let _=frame(&mut page,Vec::new()); }
        let pos=page.last_row_body_rect.expect("same session row rendered in queue pane").center();
        assert!(screen.contains(pos));
        for pressed in [true,false] {
            let _=frame(&mut page,vec![egui::Event::PointerMoved(pos),egui::Event::PointerButton{
                pos,button:egui::PointerButton::Primary,pressed,modifiers:Default::default()}]);
        }
        assert_eq!(page.selected_keys.len(),1);
        page.compact_show_queue=false;
        let _=frame(&mut page,Vec::new());
        assert!(page.last_row_body_rect.is_none());
        assert_eq!(page.selected_keys.len(),1,"changing pane must not clear the user's batch selection");
        let _=fs::remove_dir_all(dir);
    }

    /// 回归（P0）：二级说明弹窗打开时，遮罩必须夹在主页面与说明面板之间；
    /// 点击说明面板外空白只关闭说明层，不触发主页面跳转。
    #[test]
    fn help_modal_backdrop_stays_between_main_dialog_and_help_window() {
        let ctx = egui::Context::default();
        let save_dir = temp_dir_for_test("help_modal_layer_order");
        let mut page = CoachExportPage {
            active_help_topic: Some(CoachHelpTopic::LocalAgent),
            ..Default::default()
        };
        let sessions: Vec<SessionSummaryEntry> = Vec::new();
        let screen = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1360.0, 840.0));

        // 第 1 帧：渲染双栏主页面 + 二级说明弹窗
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| {
                let _ = page.render_page(ctx, UiLang::Zh, &save_dir, &sessions);
            },
        );

        // 第 2 帧：在说明面板外部（例如 (220, 220)）按下鼠标左键
        let outside_help_pos = egui::pos2(220.0, 220.0);
        let mut raw_press = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        raw_press
            .events
            .push(egui::Event::PointerMoved(outside_help_pos));
        raw_press.events.push(egui::Event::PointerButton {
            pos: outside_help_pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Default::default(),
        });
        let _ = ctx.run(raw_press, |ctx| {
            let _ = page.render_page(ctx, UiLang::Zh, &save_dir, &sessions);
        });

        // 断言 1：屏幕中心最顶层必须是 Tooltip 二级说明面板
        assert_eq!(
            ctx.layer_id_at(screen.center()),
            Some(egui::LayerId::new(
                egui::Order::Tooltip,
                egui::Id::new("ai_coach_help_window")
            )),
            "二级说明弹窗中心必须始终是 Order::Tooltip 的 ai_coach_help_window"
        );

        // 第 3 帧：松开左键完成点击，仅关闭二级说明弹窗
        let mut raw_release = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        raw_release.events.push(egui::Event::PointerButton {
            pos: outside_help_pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Default::default(),
        });
        let mut action_f3 = CoachPageAction::None;
        let _ = ctx.run(raw_release, |ctx| {
            action_f3 = page.render_page(ctx, UiLang::Zh, &save_dir, &sessions);
        });
        assert_eq!(
            action_f3,
            CoachPageAction::None,
            "二级说明弹窗打开时点击外部，只应关闭二级说明弹窗"
        );
        assert!(
            page.active_help_topic.is_none(),
            "点击二级说明遮罩后 active_help_topic 应复位为 None"
        );

        let _ = fs::remove_dir_all(&save_dir);
    }

    /// 回归（P0）：三档二次确认框必须是 `Order::Tooltip`，其 Foreground 遮罩压在主页面之上；
    /// 点击确认框外遮罩只关闭确认框，不触发主页面跳转。
    #[test]
    fn tier3_confirm_backdrop_sits_above_main_overlay_and_only_closes_itself() {
        let ctx = egui::Context::default();
        let save_dir = temp_dir_for_test("tier3_confirm_layer");
        let mut page = CoachExportPage {
            pending_tier3_confirm: Some(Tier3ConfirmState {
                session_key: "2026-11-30/VT_Pasu_Novice_S5_1796017833.json".to_string(),
                scenario_name: "VT Pasu Novice S5".to_string(),
                date_label: "2026-11-30 18:02".to_string(),
                duration_sec: 60.0,
                is_beam_or_tracking: false,
                has_replay_sidecar: true,
                replay_frame_count: 6757,
                target_count: 12,
                shot_event_count: Some(113),
                est_tier1_tokens: 1050,
                est_tier2_tokens: 5436,
                est_tier3_tokens: 12936,
                est_raw_125hz_tokens: 212498,
            }),
            ..Default::default()
        };
        let sessions: Vec<SessionSummaryEntry> = Vec::new();
        let screen = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1360.0, 840.0));

        // 第 1 帧：双栏主页面 + 三档确认框同时渲染
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| {
                let _ = page.render_page(ctx, UiLang::Zh, &save_dir, &sessions);
            },
        );

        // 断言 1：屏幕中心最顶层必须是 Tooltip 三档确认框
        assert_eq!(
            ctx.layer_id_at(screen.center()),
            Some(egui::LayerId::new(
                egui::Order::Tooltip,
                egui::Id::new("ai_coach_tier3_confirm_window")
            )),
            "三档确认框中心必须始终是 Order::Tooltip 的 ai_coach_tier3_confirm_window"
        );
        // 断言 2：确认框外空白由 Foreground 三档遮罩拦截，不会穿透到底层 SidePanel/CentralPanel
        let outside = egui::pos2(10.0, 10.0);
        assert_eq!(
            ctx.layer_id_at(outside),
            Some(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::new("ai_coach_tier3_confirm_backdrop")
            )),
            "确认框外空白应由 Foreground 的三档遮罩拦截"
        );

        // 第 2/3 帧：在确认框外按下并松开左键，只关闭确认框
        let mut raw_press = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        raw_press
            .events
            .push(egui::Event::PointerMoved(outside));
        raw_press.events.push(egui::Event::PointerButton {
            pos: outside,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Default::default(),
        });
        let _ = ctx.run(raw_press, |ctx| {
            let _ = page.render_page(ctx, UiLang::Zh, &save_dir, &sessions);
        });

        let mut raw_release = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        raw_release.events.push(egui::Event::PointerButton {
            pos: outside,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Default::default(),
        });
        let mut action = CoachPageAction::None;
        let _ = ctx.run(raw_release, |ctx| {
            action = page.render_page(ctx, UiLang::Zh, &save_dir, &sessions);
        });
        assert_eq!(
            action,
            CoachPageAction::None,
            "点击三档确认遮罩不应触发主页面跳转"
        );
        assert!(
            page.pending_tier3_confirm.is_none(),
            "点击三档确认遮罩后应复位 pending_tier3_confirm"
        );

        let _ = fs::remove_dir_all(&save_dir);
    }

    #[test]
    fn load_companion_replay_matches_identity_contract() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../../../tests/fixtures/contracts/replay_identity_v1.json"
        ))
        .unwrap();
        for case in fixture["cases"].as_array().unwrap() {
            let tmp = crate::temp_util::StagingTempDir::with_prefix("kw-replay-id-").unwrap();
            let dir = tmp.path().join("sessions");
            fs::create_dir(&dir).unwrap();
            let name = case["replay_file"].as_str().unwrap();
            let mut report = AiCoachSessionReport {
                replay_file: Some(name.to_owned()),
                ..Default::default()
            };
            report.session_meta.scenario_name = case["scenario_name"].as_str().unwrap().to_owned();
            report.session_meta.timestamp_utc = case["timestamp_utc"].as_str().unwrap().to_owned();

            // 保留原始 JSON 类型，让生产反序列化逻辑检查布尔值和浮点数。
            let mut sidecar = serde_json::to_value(SessionReplayData::default()).unwrap();
            let mut fields = case["sidecar"].as_object().unwrap().clone();
            let count = fields.remove("frame_count").unwrap().as_u64().unwrap();
            sidecar.as_object_mut().unwrap().extend(fields);
            sidecar["frames"] = Value::Array(
                (0..count)
                    .map(|i| serde_json::json!([i * 8, 0, 0, 0, [], []]))
                    .collect(),
            );
            let path = dir.join(name);
            let parent = path.parent().unwrap().canonicalize().unwrap();
            assert!(parent.starts_with(tmp.path().canonicalize().unwrap()));
            fs::write(path, serde_json::to_vec(&sidecar).unwrap()).unwrap();

            let loaded = load_companion_replay(&dir.join("run.json"), &report);
            assert_eq!(
                loaded.is_some(),
                case["accepted"].as_bool().unwrap(),
                "{}",
                case["id"]
            );
        }
    }

    #[test]
    fn tier3_exports_only_validated_replay_fields_from_the_same_session() {
        use crate::types::ReplayFrameTuple;
        let tmp = crate::temp_util::StagingTempDir::with_prefix("kw-replay-conflict-").unwrap();
        let entry = mk_entry(tmp.path(), "2026-11-28", "run.json", "Demo");
        let source = entry.path.with_extension("replay.json");
        let export = || {
            export_sessions_to_ai_coach_with_tier(
                tmp.path(),
                &[&entry],
                AiReplayDetailTier::Tier3FullTrajectory,
                UiLang::Zh,
            )
            .unwrap()
            .target_dir
        };
        // 旧报告未声明 replay_file，仍可识别同局的合法同名回放。
        let replay = SessionReplayData {
            scenario_name: entry.scenario_name.clone(),
            session_start_utc_ms: crate::gui::data::parse_timestamp_utc_to_epoch_ms(&entry.timestamp_utc)
                .unwrap() as i64,
            duration_ms: 60_000,
            frames: vec![
                ReplayFrameTuple(0, 0, 0, 0, vec![], vec![]),
                ReplayFrameTuple(60_000, 0, 0, 0, vec![], vec![]),
            ],
            ..Default::default()
        };
        let mut data = serde_json::to_value(&replay).unwrap();
        data["is_truncated_window"] = Value::Bool(true);
        data["source_start_ms"] = Value::from(240_000);
        data["personal_notes"] = Value::from("not part of the replay");
        fs::write(&source, serde_json::to_vec(&data).unwrap()).unwrap();
        let exported = export().join(canonical_session_key(&entry));
        let sidecar = exported.with_extension("replay.json");
        let read = |path: &Path| serde_json::from_slice::<Value>(&fs::read(path).unwrap()).unwrap();
        let mut expected = data.clone();
        expected.as_object_mut().unwrap().remove("personal_notes");
        assert_eq!(read(&sidecar), expected);
        assert!(read(&exported)["replay_ai_digest"].as_str().unwrap().contains("仅保留"));
        assert_eq!(read(&exported)["replay_file"], "run.replay.json");
        assert_eq!(read(&exported)["replay_digest_status"], "embedded_with_sidecar");

        let mut report = read(&entry.path);
        report["replay_file"] = Value::from("run.replay.json");
        report["session_meta"]["duration_sec"] = Value::from(1_000.0);
        report["replay_ai_digest"] = Value::from("stale");
        fs::write(&entry.path, serde_json::to_vec(&report).unwrap()).unwrap();
        let estimate = estimate_session_tier_tokens(&entry);
        assert_eq!(estimate.est_tier3_tokens - estimate.est_tier2_tokens, 60 * 125);
        let web = export_sessions_for_web_ai_with_tier(
            tmp.path(), &[&entry], WebAiExportFormat::CombinedJson,
            AiReplayDetailTier::Tier3FullTrajectory, UiLang::En,
        ).unwrap();
        let bundle = read(&web.output_file);
        let web_session = &bundle["sessions"][0];
        assert_eq!(web_session["replay_digest_status"], "embedded");
        assert!(web_session.get("replay_file").is_none());
        assert!(web_session["replay_ai_digest"].as_str().unwrap().contains("10Hz"));
        assert!(web_session["replay_ai_digest"].as_str().unwrap().contains("Truncated"));

        // 主报告旁有同名文件不代表它属于该局。重导出也必须清掉旧副本和账本引用。
        let mut other = data.clone();
        other["session_start_utc_ms"] = Value::from(replay.session_start_utc_ms + 60_000);
        let mut bad_duration = data.clone();
        bad_duration["duration_ms"] = Value::from(u32::MAX);
        data["scenario_name"] = Value::from("Other");
        for conflict in [serde_json::json!({"my_notes":"private"}), other, data, bad_duration] {
            fs::write(&source, serde_json::to_vec(&conflict).unwrap()).unwrap();
            assert!(!estimate_session_tier_tokens(&entry).has_replay_sidecar);
            let root = export();
            assert!(!sidecar.exists());
            assert!(read(&exported).get("replay_file").is_none());
            assert!(read(&exported).get("replay_ai_digest").is_none());
            assert!(!fs::read_to_string(root.join("manifest.json"))
                .unwrap()
                .contains("run.replay.json"));
            assert_eq!(read(&source), conflict);
        }
    }

    #[test]
    fn test_export_copies_companion_replay_sidecar_and_generates_three_tiers() {
        use crate::types::{
            ReplayCombatEvent, ReplayFrameTuple, ReplayTargetMeta, SessionReplayData,
            ShotEventRecord, REPLAY_SCHEMA_VERSION,
        };

        let save_dir = temp_dir_for_test("replay_sidecar_tiers");
        let entry = mk_entry(
            &save_dir,
            "2026-11-30",
            "pasu_tier_test.json",
            "VT Pasu Novice S5",
        );

        let mut shots = Vec::new();
        for i in 1..=20 {
            shots.push(ShotEventRecord {
                shot_id: i,
                t_ms: i as f64 * 500.0,
                is_hit: i % 3 != 0,
                u_norm: if i % 3 == 0 { 1.25 } else { 0.25 },
                v_norm: -0.15,
                r_norm: if i % 3 == 0 { 1.26 } else { 0.29 },
                target_dist_cm: 2400.0,
                target_radius_cm: 60.0,
                flick_angle_deg: 6.5,
                direction_sector: "NE".to_string(),
                ttfm_ms: 140.0,
                primary_flick_ms: 180.0,
                micro_corr_ms: 55.0,
                trigger_delay_ms: 35.0,
                landing_type: if i % 3 == 0 {
                    "OVERSHOOT".to_string()
                } else {
                    "ON_TARGET".to_string()
                },
                landing_ratio: 1.15,
                path_eff: 0.91,
                pre_click_drift_norm: 0.08,
                ..Default::default()
            });
        }

        let report = AiCoachSessionReport {
            schema_version: "1.0.0".to_string(),
            session_meta: crate::types::SessionMeta {
                scenario_name: "VT Pasu Novice S5".to_string(),
                timestamp_utc: "2026-11-30T10:00:00Z".to_string(),
                duration_sec: 10.0,
                fov_horizontal: 103.0,
                ..Default::default()
            },
            shot_events: shots,
            replay_file: Some("pasu_tier_test.replay.json".to_string()),
            ..Default::default()
        };
        fs::write(&entry.path, serde_json::to_string_pretty(&report).unwrap()).unwrap();

        // 写入同目录 125Hz .replay.json 侧车
        let mut rep_frames = Vec::new();
        for i in 0..1250 {
            rep_frames.push(ReplayFrameTuple(
                if i == 0 { 0 } else { 8 },
                0,
                (i as i16 % 400) - 200,
                1,
                if i == 0 { vec![1] } else { vec![] },
                vec![],
            ));
        }
        let rep_data = SessionReplayData {
            source_start_ms: None,
            replay_version: REPLAY_SCHEMA_VERSION.to_string(),
            scenario_name: "VT Pasu Novice S5".to_string(),
            session_start_utc_ms: crate::gui::data::parse_timestamp_utc_to_epoch_ms(
                &report.session_meta.timestamp_utc,
            ).unwrap() as i64,
            duration_ms: 10_000,
            base_interval_ms: 8,
            cam_origin_cm: [0, 0, 100],
            cam_keys: vec![(0, [0, 0, 100])],
            target_catalog: vec![ReplayTargetMeta {
                target_uid: 1,
                collider_kind: 0,
                radius_cm: 60.0,
                half_height_cm: 60.0,
                anchor_pos_cm: [2000, 0, 100],
            }],
            frames: rep_frames,
            events: vec![ReplayCombatEvent {
                t_offset_ms: 1500,
                event_kind: 0,
                target_uid: 1,
                plane_du_mm: 750,
                plane_dv_mm: -120,
                pitch_centi_deg: 0,
                yaw_centi_deg: 120,
            }],
            is_truncated_window: false,
            map_boxes: Vec::new(),
            count_timeline: None,
        };
        let sidecar_path = entry.path.parent().unwrap().join("pasu_tier_test.replay.json");
        fs::write(&sidecar_path, serde_json::to_string(&rep_data).unwrap()).unwrap();

        let orig_json_len = fs::metadata(&entry.path).unwrap().len() as usize;
        let exported_json_path = ai_coach_dir_for_save_dir(&save_dir)
            .join("exported_sessions")
            .join("2026-11-30")
            .join("pasu_tier_test.json");
        let copied_sidecar = ai_coach_dir_for_save_dir(&save_dir)
            .join("exported_sessions")
            .join("2026-11-30")
            .join("pasu_tier_test.replay.json");
        let manifest_path = ai_coach_dir_for_save_dir(&save_dir)
            .join("exported_sessions")
            .join("manifest.json");

        // 1a. 本地 Agent L1：剥离 shot_events，不嵌入 replay_ai_digest，不拷贝 .replay.json
        let res_a1 = export_sessions_to_ai_coach_with_tier(
            &save_dir,
            &[&entry],
            AiReplayDetailTier::Tier1Summary,
            UiLang::Zh,
        )
        .unwrap();
        assert_eq!(res_a1.exported_count, 1);
        assert!(!copied_sidecar.is_file(), "L1 不应拷贝 .replay.json 侧车");
        let j_a1: Value = serde_json::from_str(&fs::read_to_string(&exported_json_path).unwrap()).unwrap();
        assert_eq!(j_a1["export_replay_tier"], "L1");
        assert!(j_a1.get("shot_events").is_none());
        assert!(j_a1.get("shot_events_compact_csv").is_none());
        assert!(j_a1.get("replay_ai_digest").is_none());
        let mf_a1 = fs::read_to_string(&manifest_path).unwrap();
        assert!(mf_a1.contains("\"replay_tier\": \"L1\""));

        // 1b. 本地 Agent L2（默认推荐）：紧凑 CSV + 350ms 微回放，不拷贝数百 KB 原始 .replay.json，且体积显著小于原 JSON
        let res_a2 = export_sessions_to_ai_coach(&save_dir, &[&entry]).unwrap();
        assert_eq!(res_a2.exported_count, 1);
        assert!(!copied_sidecar.is_file(), "L2 不应拷贝原始 .replay.json 侧车");
        let raw_a2 = fs::read_to_string(&exported_json_path).unwrap();
        assert!(
            raw_a2.len() < orig_json_len,
            "L2 瘦身 JSON ({}) 应显著小于原始 JSON ({})",
            raw_a2.len(),
            orig_json_len
        );
        let j_a2: Value = serde_json::from_str(&raw_a2).unwrap();
        assert_eq!(j_a2["export_replay_tier"], "L2");
        assert!(j_a2.get("shot_events").is_none());
        let csv_a2 = j_a2["shot_events_compact_csv"].as_str().unwrap();
        assert!(csv_a2.contains("id,t_s,hit,u_r,v_r"));
        let dig_a2 = j_a2["replay_ai_digest"].as_str().unwrap();
        assert!(dig_a2.contains("Miss#1"));
        assert!(!dig_a2.contains("t_s,pitch_deg,yaw_deg,aim_spd_deg_s"));

        // 用同名目录模拟目的文件不可替换，不能覆盖已成功导出的 L2。
        fs::create_dir(&copied_sidecar).unwrap();
        let failure = export_sessions_to_ai_coach_with_tier(
            &save_dir, &[&entry], AiReplayDetailTier::Tier3FullTrajectory, UiLang::Zh,
        );
        assert!(matches!(failure, Err(msg) if msg.contains("L3 回放复制失败")));
        assert_eq!(fs::read_to_string(&exported_json_path).unwrap(), raw_a2);
        assert!(fs::read_to_string(&manifest_path).unwrap().contains("\"replay_tier\": \"L2\""));
        fs::remove_dir(&copied_sidecar).unwrap();

        // 1c. 本地 Agent L3：嵌入 10Hz 全程轨迹并同步拷贝 .replay.json，且不把 .replay.json 误识别为第二局
        let res_a3 = export_sessions_to_ai_coach_with_tier(
            &save_dir,
            &[&entry],
            AiReplayDetailTier::Tier3FullTrajectory,
            UiLang::Zh,
        )
        .unwrap();
        assert_eq!(res_a3.exported_count, 1);
        assert!(copied_sidecar.is_file(), "L3 导出应同步拷贝 .replay.json 侧车");
        let j_a3: Value = serde_json::from_str(&fs::read_to_string(&exported_json_path).unwrap()).unwrap();
        assert_eq!(j_a3["export_replay_tier"], "L3");
        assert!(j_a3["replay_ai_digest"]
            .as_str()
            .unwrap()
            .contains("t_s,pitch_deg,yaw_deg,aim_spd_deg_s"));
        let mf_a3 = fs::read_to_string(&manifest_path).unwrap();
        assert!(mf_a3.contains("\"replay_rel_path\""));
        assert!(mf_a3.contains("\"replay_tier\": \"L3\""));
        let reloaded_state = load_coach_state(&ai_coach_dir_for_save_dir(&save_dir));
        assert_eq!(
            reloaded_state.exported.len(),
            1,
            "扫描 exported_sessions 时不得将 .replay.json 误识别为第二局会话"
        );

        // 1d. 降档回 L1 重新导出时应自动清理旧 L3 侧车，且原始 sessions/ 文件丝毫未变
        let _ = export_sessions_to_ai_coach_with_tier(
            &save_dir,
            &[&entry],
            AiReplayDetailTier::Tier1Summary,
            UiLang::Zh,
        )
        .unwrap();
        assert!(!copied_sidecar.is_file(), "降档导出 L1 后应清理残留的旧 .replay.json");
        assert!(sidecar_path.is_file(), "原始 sessions/ 下的 .replay.json 必须保持原样");
        let orig_after: Value = serde_json::from_str(&fs::read_to_string(&entry.path).unwrap()).unwrap();
        assert_eq!(orig_after["shot_events"].as_array().unwrap().len(), 20);

        // 2. 验证三档导出与 Token 递进关系：L1 < L2 < L3，且 L2 包含 350ms 微回放、L3 包含 10Hz 全程轨迹
        let r_l1 = export_sessions_for_web_ai_with_tier(
            &save_dir,
            &[&entry],
            WebAiExportFormat::MarkdownPrompt,
            AiReplayDetailTier::Tier1Summary,
            UiLang::Zh,
        )
        .unwrap();
        let r_l2 = export_sessions_for_web_ai_with_tier(
            &save_dir,
            &[&entry],
            WebAiExportFormat::MarkdownPrompt,
            AiReplayDetailTier::Tier2KeyReplay,
            UiLang::Zh,
        )
        .unwrap();
        let r_l3 = export_sessions_for_web_ai_with_tier(
            &save_dir,
            &[&entry],
            WebAiExportFormat::MarkdownPrompt,
            AiReplayDetailTier::Tier3FullTrajectory,
            UiLang::Zh,
        )
        .unwrap();

        let s_l1 = fs::read_to_string(&r_l1.output_file).unwrap();
        let s_l2 = fs::read_to_string(&r_l2.output_file).unwrap();
        let s_l3 = fs::read_to_string(&r_l3.output_file).unwrap();

        assert!(s_l1.len() < s_l2.len(), "L1 体积应显著小于 L2");
        assert!(s_l2.len() < s_l3.len(), "L2 体积应显著小于 L3");
        assert!(!s_l1.contains("Miss#1"));
        assert!(s_l2.contains("Miss#1"));
        assert!(s_l2.contains("id,t_s,hit,u_r,v_r"));
        assert!(!s_l2.contains("t_s,pitch_deg,yaw_deg,aim_spd_deg_s"));
        assert!(s_l3.contains("t_s,pitch_deg,yaw_deg,aim_spd_deg_s"));

        let est = estimate_session_tier_tokens(&entry);
        assert!(est.has_replay_sidecar);
        assert!(est.est_tier1_tokens < est.est_tier2_tokens);
        assert!(est.est_tier2_tokens < est.est_tier3_tokens);

        let _ = fs::remove_dir_all(&save_dir);
    }

    #[test]
    fn test_token_formatting_and_batch_estimation_and_hover_hints() {
        assert_eq!(format_token_count(0), "0");
        assert_eq!(format_token_count(950), "950");
        assert_eq!(format_token_count(1050), "1,050");
        assert_eq!(format_token_count(212498), "212,498");

        let save_dir = temp_dir_for_test("batch_token_est");
        let e1 = mk_entry(&save_dir, "2026-11-30", "est_1.json", "1wall 6targets small");
        let e2 = mk_entry(&save_dir, "2026-11-30", "est_2.json", "VT Pasu Novice S5");
        let refs = [&e1, &e2];

        assert_eq!(
            estimate_batch_export_tokens(&[], AiReplayDetailTier::Tier2KeyReplay, None),
            0
        );

        let t1_agent = estimate_batch_export_tokens(&refs, AiReplayDetailTier::Tier1Summary, None);
        let t2_agent =
            estimate_batch_export_tokens(&refs, AiReplayDetailTier::Tier2KeyReplay, None);
        let t3_agent =
            estimate_batch_export_tokens(&refs, AiReplayDetailTier::Tier3FullTrajectory, None);
        let t2_web_md = estimate_batch_export_tokens(
            &refs,
            AiReplayDetailTier::Tier2KeyReplay,
            Some(WebAiExportFormat::MarkdownPrompt),
        );
        let t2_web_csv = estimate_batch_export_tokens(
            &refs,
            AiReplayDetailTier::Tier2KeyReplay,
            Some(WebAiExportFormat::CsvSummary),
        );

        assert!(t1_agent < t2_agent, "L1 Token 应显著低于 L2");
        assert!(t2_agent < t3_agent, "L2 Token 应显著低于 L3");
        assert!(t2_web_md > t2_agent, "网页端 Markdown 应包含提示词开销");
        assert!(t2_web_csv < t1_agent, "纯表格 CSV 应比 L1 更省");

        for tier in AiReplayDetailTier::BATCH_TIERS {
            let zh = tier.hover_detail_i18n(UiLang::Zh);
            let en = tier.hover_detail_i18n(UiLang::En);
            assert!(zh.contains("Token") && zh.contains("会发送"));
            assert!(en.contains("Token") && en.contains("Sends"));
        }
        assert!(
            AiReplayDetailTier::Tier2KeyReplay
                .label_i18n(UiLang::Zh)
                .contains("推荐")
        );

        let _ = fs::remove_dir_all(&save_dir);
    }

    #[test]
    fn tier3_estimates_do_not_wrap_on_extreme_report_duration() {
        let tmp = crate::temp_util::StagingTempDir::with_prefix("kw-estimate-").unwrap();
        let mut entry = mk_entry(tmp.path(), "2026-11-28", "run.json", "Pasu");
        let tier = AiReplayDetailTier::Tier3FullTrajectory;
        entry.duration_sec = 1e30;
        let single = estimate_single_entry_tokens_fast(&entry, tier);
        assert!(single > estimate_single_entry_tokens_fast(&entry, AiReplayDetailTier::Tier2KeyReplay));
        assert!(estimate_batch_export_tokens(&[&entry, &entry], tier, None) >= single);
    }

    #[test]
    fn long_clicking_runs_render_default_coach_page_at_400_401_and_600_kills() {
        let save_dir = temp_dir_for_test("coach_large_kill_count");
        for kills in [400, 401, 600] {
            let entry = mk_entry(
                &save_dir,
                "2026-11-30",
                &format!("high_kills_{kills}.json"),
                "1wall 6targets small",
            );
            let mut report: AiCoachSessionReport =
                serde_json::from_slice(&fs::read(&entry.path).unwrap()).unwrap();
            report.session_meta.duration_sec = 300.0;
            report.session_meta.integrity_check.official_shots_fired = kills * 5 / 4;
            report.session_meta.integrity_check.telemetry_shots_fired = kills * 5 / 4;
            report.session_meta.integrity_check.official_shots_hit = kills;
            report.session_meta.integrity_check.telemetry_shots_hit = kills;
            report.overall_summary.kills_total = kills;
            report.overall_summary.avg_ttk_ms = 480.0;
            report.overall_summary.accuracy_pct = 80.0;
            fs::write(&entry.path, serde_json::to_vec(&report).unwrap()).unwrap();
        }

        let mut sessions = Vec::new();
        crate::gui::data::scan_sessions_recursive_one_level(
            &save_dir.join("sessions"),
            &mut sessions,
        );
        sessions.sort_by_key(|entry| entry.kills_total);
        assert_eq!(
            sessions
                .iter()
                .map(|entry| entry.kills_total)
                .collect::<Vec<_>>(),
            [400, 401, 600]
        );
        assert!(sessions
            .iter()
            .all(|entry| entry.category == ScenarioCategory::Static
                && !entry.is_empty_run
                && !entry.is_incomplete));
        for entry in &sessions {
            assert_eq!(
                estimate_batch_export_tokens(&[entry], AiReplayDetailTier::Tier2KeyReplay, None),
                8_670
            );
        }
        let mut page = CoachExportPage::default();
        assert_eq!(page.batch_replay_tier, AiReplayDetailTier::Tier2KeyReplay);
        for width in [520.0, 1360.0] {
            let ctx = egui::Context::default();
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 840.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    assert_eq!(
                        page.render_page(ctx, UiLang::Zh, &save_dir, &sessions),
                        CoachPageAction::None
                    )
                },
            );
        }
        let _ = fs::remove_dir_all(&save_dir);
    }

    /// 回归：行内「导出完整回放」按钮不能被整行点击勾选吞掉，点击按钮中心应弹出三档确认弹窗且不误勾选该行
    #[test]
    fn row_full_replay_button_click_opens_tier3_confirm_modal() {
        let ctx = egui::Context::default();
        let save_dir = temp_dir_for_test("row_full_replay_click");
        let e1 = mk_entry(&save_dir, "2026-12-01", "row_btn_1.json", "1wall 6targets small");
        let sessions = vec![e1];
        let mut page = CoachExportPage::default();
        let screen = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1360.0, 840.0));

        // 第 1 帧：渲染列表，记录「导出完整回放」按钮屏幕坐标
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| {
                let _ = page.render_page(ctx, UiLang::Zh, &save_dir, &sessions);
            },
        );
        // egui SidePanel/Frame 首帧可能仍在收敛布局，补跑一帧确保坐标稳定
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| {
                let _ = page.render_page(ctx, UiLang::Zh, &save_dir, &sessions);
            },
        );
        let btn_center = page
            .last_full_replay_btn_rect
            .expect("列表行应渲染并记录「导出完整回放」按钮区域")
            .center();

        // 第 2/3 帧：向按钮中心发送左键按下与松开
        let mut raw_press = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        raw_press.events.push(egui::Event::PointerMoved(btn_center));
        raw_press.events.push(egui::Event::PointerButton {
            pos: btn_center,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Default::default(),
        });
        let _ = ctx.run(raw_press, |ctx| {
            let _ = page.render_page(ctx, UiLang::Zh, &save_dir, &sessions);
        });

        let mut raw_release = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        raw_release.events.push(egui::Event::PointerMoved(btn_center));
        raw_release.events.push(egui::Event::PointerButton {
            pos: btn_center,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Default::default(),
        });
        let _ = ctx.run(raw_release, |ctx| {
            let _ = page.render_page(ctx, UiLang::Zh, &save_dir, &sessions);
        });

        assert!(
            page.pending_tier3_confirm.is_some(),
            "点击行内「导出完整回放」按钮应弹出确认弹窗"
        );
        assert!(
            page.selected_keys.is_empty(),
            "点击行内「导出完整回放」按钮不应误勾选该行"
        );

        let _ = fs::remove_dir_all(&save_dir);
    }

    #[test]
    fn test_load_and_export_preserves_active_prescription() {
        let dir = std::env::temp_dir().join(format!(
            "kovaaks_rx_preserve_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let coach_dir = dir.join("ai coach");
        let state_dir = coach_dir.join("state");
        fs::create_dir_all(&state_dir).unwrap();
        let state_json = r#"{
  "schema_version": 1,
  "updated_at": "2026-12-06T12:00:00Z",
  "exported": {},
  "analyzed": {},
  "active_prescription": {
    "prescription_id": "rx_20261206_120000",
    "created_at": "2026-12-06T12:00:00Z",
    "created_at_epoch_ms": 1796558400000,
    "playlist_name": "AI_Coach_Daily",
    "playlist_file_path": "D:/SteamLibrary/Playlists/AI_Coach_Daily.json",
    "diagnosis_focus": "压制早按抢射",
    "items": [
      {
        "scenario_name": "1w4ts reload",
        "target_runs": 3,
        "physics_tag": "Static Micro | Sphere R=3.5 | Speed=0 | 1-Hit",
        "target_metric_goal": "早按抢射率 < 20%",
        "action_cue": "进靶停稳再按左键"
      }
    ]
  }
}"#;
        fs::write(state_dir.join("coach_state.json"), state_json).unwrap();

        let loaded = load_coach_state(&coach_dir);
        let rx = loaded
            .active_prescription
            .as_ref()
            .expect("should parse active_prescription");
        assert_eq!(rx.playlist_name, "AI_Coach_Daily");
        assert_eq!(rx.items.len(), 1);
        assert_eq!(rx.items[0].target_runs, 3);

        // 创建一条空对局导出并触发 state 写回，验证不会丢弃 active_prescription
        let session_path = dir.join("sample_session.json");
        let sample_report = AiCoachSessionReport::default();
        fs::write(
            &session_path,
            serde_json::to_string(&sample_report).unwrap(),
        )
        .unwrap();
        let entry = SessionSummaryEntry {
            goal_evidence: None,
            path: session_path,
            file_name: "sample_session.json".into(),
            scenario_name: "1w4ts reload".into(),
            scenario_hash: "h".into(),
            timestamp_utc: "2026-12-06T12:10:00Z".into(),
            epoch_ms: 1_796_559_000_000,
            date_label: "2026-12-06 12:10".into(),
            date_day: "2026-12-06".into(),
            category: ScenarioCategory::Static,
            coordinate_system: "view_aligned_target_plane_normalized_uv".into(),
            is_backfill: false,
            is_synthetic: false,
            is_empty_run: false,
            is_incomplete: false,
            had_pause: false,
            score_known: true,
            official_score: 100.0,
            accuracy_pct: 90.0,
            kills_total: 80,
            avg_ttk_ms: 600.0,
            on_target_initial_pct: 60.0,
            overshoot_pct: 15.0,
            ldlj: -14.0,
            path_eff_pct: 88.0,
            max_on_target_streak_ms: 0.0,
            sector_settings: None,
            modified_epoch_secs: 1_796_559_000,
            duration_sec: 60.0,
            cm_per_360: Some(35.0),
        };
        let _ = export_sessions_to_ai_coach_with_tier(
            &dir,
            &[&entry],
            AiReplayDetailTier::Tier1Summary,
            UiLang::Zh,
        )
        .unwrap();

        let reloaded = load_coach_state(&coach_dir);
        assert_eq!(reloaded.active_prescription.as_ref(), Some(rx));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mixed_mechanism_exports_counts_without_discrete_metrics() {
        use super::objective::*;
        let dir = crate::temp_util::StagingTempDir::with_prefix("kw-mixed-").unwrap();
        let entry = mk_entry(dir.path(), "2026-12-29", "mixed.json", "Pasu");
        let mut report: AiCoachSessionReport =
            serde_json::from_slice(&fs::read(&entry.path).unwrap()).unwrap();
        report.session_meta.integrity_check = crate::types::IntegrityCheck {
            mixed_weapon_mechanism: true,
            perf_file_matched: true,
            official_score: 911.,
            official_shots_fired: 1020,
            telemetry_shots_fired: 1020,
            official_shots_hit: 510,
            telemetry_shots_hit: 510,
            ..Default::default()
        };
        report.tracking_analysis.applicable = true;
        report.overall_summary.accuracy_pct = 50.;
        let raw = serde_json::to_string(&report).unwrap();
        for tier in [
            AiReplayDetailTier::Tier1Summary,
            AiReplayDetailTier::Tier2KeyReplay,
            AiReplayDetailTier::Tier3FullTrajectory,
        ] {
            let json = build_tiered_objective_json_value(
                &entry,
                &raw,
                Some(&report),
                None,
                tier,
                UiLang::Zh,
            );
            assert_eq!(json["is_beam_tracking_session"], false);
            let ic = &json["session_meta"]["integrity_check"];
            assert_eq!(ic["mixed_weapon_mechanism"], true);
            assert_eq!(ic["official_score"], 911.);
            assert_eq!(ic["telemetry_shots_fired"], 1020);
            assert!(json.get("shot_events_compact_csv").is_none());
        }
        fs::write(&entry.path, &raw).unwrap();
        let estimate = estimate_session_tier_tokens(&entry);
        assert!(!estimate.is_beam_or_tracking);
        assert_eq!(estimate.shot_event_count, None);
        let seq = crate::gui::replay_math::ReplaySequence {
            duration_ms: 2000,
            frames: [0., 2000.]
                .into_iter()
                .map(|t_ms| crate::gui::replay_math::ResolvedFrame {
                    t_ms,
                    cam_pos: [0.; 3],
                    pitch_deg: 0.,
                    yaw_deg: 0.,
                    primary_uid: 0,
                    targets: vec![],
                })
                .collect(),
            ..Default::default()
        };
        let digest = format_replay_digest_for_ai(
            &seq,
            Some(&report),
            AiReplayDetailTier::Tier2KeyReplay,
            UiLang::En,
        );
        assert!(digest.contains(",NA,NA"));
        assert!(digest.contains("Per-shot analysis unavailable"));
        assert!(!digest.contains("Continuous beam session"));
        let rows = [build_objective_row(0, &entry, Some(&report), UiLang::En)];
        let csv = format_web_ai_csv(&rows);
        let fields: Vec<_> = csv.lines().nth(1).unwrap().split(',').collect();
        assert!(fields[4].contains("Per-shot analysis unavailable"));
        assert_eq!(&fields[12..14], &["510", "1020"]);
        assert!(fields[22..30].iter().all(|v| v.is_empty()));
        assert!(fields[33..41].iter().all(|v| v.is_empty()));
        let md = format_web_ai_markdown_or_txt(
            &rows,
            &[],
            AiReplayDetailTier::Tier1Summary,
            "",
            true,
            UiLang::En,
        );
        assert!(md.contains("510/1020"));
        assert!(!md.contains("Initial On-Target 0.0%"));
        assert!(!md.contains("Continuous Beam Tracking"));
    }

    #[test]
    fn web_export_keeps_discrete_clicks_and_distinguishes_beam_switching() {
        let dir = temp_dir_for_test("mixed");
        let entry = mk_entry(&dir, "2026-12-01", "pasu.json", "Pasu");
        let mut report: AiCoachSessionReport =
            serde_json::from_slice(&fs::read(&entry.path).unwrap()).unwrap();
        report.tracking_analysis.applicable = true;
        report.tracking_analysis.time_on_target_pct = 64.0;
        report.shot_events.push(Default::default());
        report.flick_kinetics.total_flicks_analyzed = 1;
        report
            .flick_kinetics
            .initial_landing_classification_pct
            .on_target_initial = 73.0;
        report.reaction_time_funnel_ms.total_ttfs_avg = 412.0;
        let export = |r: &AiCoachSessionReport, fmt| {
            fs::write(&entry.path, serde_json::to_vec(r).unwrap()).unwrap();
            let result = export_sessions_for_web_ai(&dir, &[&entry], fmt, UiLang::En).unwrap();
            fs::read_to_string(result.output_file).unwrap()
        };
        let click = export(&report, WebAiExportFormat::MarkdownPrompt);
        let estimate = estimate_session_tier_tokens(&entry);
        assert_eq!(estimate.shot_event_count, Some(1));
        assert!(!estimate.is_beam_or_tracking);
        assert!(click.contains("Initial On-Target 73.0%"));
        assert!(click.contains("TTFS 412ms"));
        assert!(click.contains("On-Target 64.0%"));
        assert!(!click.contains("Velocity Gain 0.000"));
        assert!(!click.contains("Reversal Latency 0.0ms"));
        report.is_beam_tracking_session = true;
        report.shot_events.clear();
        report.tracking_analysis.applicable = false;
        let beam = export(&report, WebAiExportFormat::TxtSummary);
        assert!(beam.contains("Beam Switching"));
        assert!(!beam.contains("- Flick & Reaction:"));
        assert!(!beam.contains("- Tracking:"));
        let csv = export(&report, WebAiExportFormat::CsvSummary);
        let mut rows = csv.lines();
        let fields: BTreeMap<_, _> = rows
            .next()
            .unwrap()
            .split(',')
            .zip(rows.next().unwrap().split(','))
            .collect();
        for field in [
            "ttfm_ms",
            "on_target_initial_pct",
            "velocity_gain_mean",
            "pre_click_12ms_drift_norm",
        ] {
            assert_eq!(fields[field], "");
        }
        // 旧版光束转火没有显式标记，只能在瘦身前凭逐 tick 证据判型。
        report.is_beam_tracking_session = false;
        report.shot_events = vec![
            crate::types::ShotEventRecord {
                ttfm_ms: 17.0,
                ..Default::default()
            };
            300
        ];
        let json = export(&report, WebAiExportFormat::CombinedJson);
        let estimate = estimate_session_tier_tokens(&entry);
        assert_eq!(estimate.shot_event_count, None);
        assert!(estimate.is_beam_or_tracking);
        assert!(!json.contains("shot_events_compact_csv"));
        let summary: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(summary["sessions"][0]["is_beam_tracking_session"], true);
        assert!(!export(&report, WebAiExportFormat::MarkdownPrompt).contains("id,t_s,"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn prescription_counts_each_complete_run_once_in_chronological_order() {
        let dir = temp_dir_for_test("rx_repeat");
        let item = PrescribedScenarioItem {
            scenario_name: "Pasu".into(),
            target_runs: 2,
            ..Default::default()
        };
        let rx = AiTrainingPrescription {
            items: vec![item.clone(), item],
            ..Default::default()
        };
        let mut sessions = Vec::new();
        for i in (0..4).rev() {
            let mut s = mk_entry(&dir, "2026-12-01", &format!("{i}.json"), "PASU");
            s.epoch_ms += i;
            s.official_score = i as f32;
            s.is_incomplete = i == 1;
            sessions.push(s);
        }
        let progress = evaluate_prescription_progress(&rx, &sessions);
        assert_eq!(progress[0].completed_runs, 2);
        assert_eq!(progress[0].best_score, Some(2.0));
        assert_eq!(progress[1].completed_runs, 1);
        assert_eq!(progress[1].best_score, Some(3.0));
        assert!(!progress[1].is_done);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn test_evaluate_prescription_progress_time_window_and_counts() {
        let rx = AiTrainingPrescription {
            prescription_id: "rx_1".into(),
            created_at: "2026-12-06T12:00:00Z".into(),
            created_at_epoch_ms: 1_796_558_400_000,
            playlist_name: "AI_Coach_Daily".into(),
            items: vec![PrescribedScenarioItem {
                scenario_name: "1w4ts reload".into(),
                target_runs: 2,
                ..Default::default()
            }],
            ..Default::default()
        };
        let make_entry = |name: &str, scen: &str, epoch: u64, score: f32, acc: f32| SessionSummaryEntry {
            goal_evidence: None,
            path: PathBuf::from(name),
            file_name: name.into(),
            scenario_name: scen.into(),
            scenario_hash: "h".into(),
            timestamp_utc: "2026-12-06T12:10:00Z".into(),
            epoch_ms: epoch,
            date_label: "2026-12-06 12:10".into(),
            date_day: "2026-12-06".into(),
            category: ScenarioCategory::Static,
            coordinate_system: "view_aligned_target_plane_normalized_uv".into(),
            is_backfill: false,
            is_synthetic: false,
            is_empty_run: false,
            is_incomplete: false,
            had_pause: false,
            score_known: true,
            official_score: score,
            accuracy_pct: acc,
            kills_total: 80,
            avg_ttk_ms: 600.0,
            on_target_initial_pct: 60.0,
            overshoot_pct: 15.0,
            ldlj: -14.0,
            path_eff_pct: 88.0,
            max_on_target_streak_ms: 0.0,
            sector_settings: None,
            modified_epoch_secs: epoch / 1000,
            duration_sec: 60.0,
            cm_per_360: Some(35.0),
        };
        let mut synth = make_entry("synth.json", "1w4ts reload", 1_796_560_000_000, 120.0, 99.0);
        synth.is_synthetic = true;
        let old_run = make_entry("old.json", "1w4ts reload", 1_796_550_000_000, 130.0, 95.0);
        let r1 = make_entry("r1.json", "1w4ts Reload (Live Capture)", 1_796_559_000_000, 108.0, 88.0);
        let r2 = make_entry("r2.json", "1w4ts reload", 1_796_559_600_000, 114.0, 92.0);

        let prog = evaluate_prescription_progress(&rx, &[r2, r1, old_run, synth]);
        assert_eq!(prog.len(), 1);
        assert_eq!(prog[0].completed_runs, 2);
        assert!(prog[0].is_done);
        assert_eq!(prog[0].best_score, Some(114.0));
        assert!((prog[0].avg_accuracy_pct.unwrap() - 90.0).abs() < 1e-4);
        assert_eq!(prog[0].latest_session_path, Some(PathBuf::from("r2.json")));
    }

    #[test]
    fn test_prescription_card_renders_without_horizontal_overflow() {
        let rx = AiTrainingPrescription {
            prescription_id: "rx_1".into(),
            created_at: "2026-12-06T12:00:00Z".into(),
            created_at_epoch_ms: 1_796_558_400_000,
            playlist_name: "AI_Coach_Daily".into(),
            playlist_file_path: "D:/SteamLibrary/Playlists/AI_Coach_Daily.json".into(),
            diagnosis_focus: "压制早按抢射（准星进靶停稳再按左键）并改善右外缘视野初动".into(),
            items: vec![PrescribedScenarioItem {
                scenario_name: "1w4ts reload".into(),
                target_runs: 3,
                physics_tag: "Static Micro | Sphere R=3.5 | Speed=0 | 1-Hit | AccMult".into(),
                target_metric_goal: "早按抢射率 < 20%".into(),
                action_cue: "等准星确认进靶再按左键，宁慢 25ms 不抢射".into(),
            }],
        };
        for (lang, width) in [(UiLang::Zh, 1180.0), (UiLang::En, 740.0)] {
            let ctx = egui::Context::default();
            crate::gui::theme::configure_visuals_and_fonts(&ctx);
            let out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 600.0))),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let viewport = ui.max_rect();
                        let _ = render_active_prescription_card(ui, &rx, &[], lang);
                        assert!(
                            ui.min_rect().right() <= viewport.right() + 4.0,
                            "prescription card overflowed at width={width}"
                        );
                    });
                },
            );
            assert!(!out.shapes.is_empty());
        }
    }

    #[test]
    fn test_local_and_web_export_skip_incomplete_and_corrupted_sessions() {
        let dir = std::env::temp_dir().join("kovaaks_export_skip_bad_test");
        let _ = fs::remove_dir_all(&dir);
        let sessions_dir = dir.join("sessions").join("2026-12-06");
        fs::create_dir_all(&sessions_dir).unwrap();

        let mk_report = |incomplete: bool| {
            let mut r = AiCoachSessionReport {
                schema_version: "1.0.0".into(),
                ..Default::default()
            };
            r.session_meta.scenario_name = "1wall 6targets small".into();
            r.session_meta.timestamp_utc = "2026-12-06T12:00:00Z".into();
            r.session_meta.duration_sec = 60.0;
            r.session_meta.integrity_check = crate::types::IntegrityCheck {
                incomplete_frame_data: incomplete,
                perf_file_matched: true,
                official_shots_fired: 100,
                telemetry_shots_fired: if incomplete { 45 } else { 100 },
                official_shots_hit: 90,
                telemetry_shots_hit: if incomplete { 40 } else { 90 },
                official_score: 900.0,
                ..Default::default()
            };
            r.accuracy_heatmap.coordinate_system =
                "view_aligned_target_plane_normalized_uv".into();
            r
        };

        let good_path = sessions_dir.join("good.json");
        let inc_path = sessions_dir.join("incomplete.json");
        let bad_path = sessions_dir.join("corrupted.json");
        fs::write(&good_path, serde_json::to_string(&mk_report(false)).unwrap()).unwrap();
        fs::write(&inc_path, serde_json::to_string(&mk_report(true)).unwrap()).unwrap();
        fs::write(&bad_path, "{ \"schema_version\": \"1.0.0\", \"broken\": ").unwrap();

        let mk_entry = |p: PathBuf, name: &str, incomplete: bool| SessionSummaryEntry {
            goal_evidence: None,
            path: p,
            file_name: name.into(),
            scenario_name: "1wall 6targets small".into(),
            scenario_hash: "h".into(),
            timestamp_utc: "2026-12-06T12:00:00Z".into(),
            epoch_ms: 1_796_558_400_000,
            date_label: "2026-12-06 12:00".into(),
            date_day: "2026-12-06".into(),
            category: ScenarioCategory::Static,
            coordinate_system: "view_aligned_target_plane_normalized_uv".into(),
            is_backfill: false,
            is_synthetic: false,
            is_empty_run: false,
            is_incomplete: incomplete,
            had_pause: false,
            score_known: true,
            official_score: 900.0,
            accuracy_pct: 90.0,
            kills_total: 90,
            avg_ttk_ms: 500.0,
            on_target_initial_pct: 70.0,
            overshoot_pct: 10.0,
            ldlj: -4.0,
            path_eff_pct: 90.0,
            max_on_target_streak_ms: 0.0,
            sector_settings: None,
            modified_epoch_secs: 0,
            duration_sec: 60.0,
            cm_per_360: None,
        };

        let e_good = mk_entry(good_path, "good.json", false);
        let e_inc = mk_entry(inc_path, "incomplete.json", true);
        let e_bad = mk_entry(bad_path, "corrupted.json", false);

        // 本地 Agent 导出应只导出 good.json，跳过 incomplete 与 corrupted
        let res_local = export_sessions_to_ai_coach_with_tier(
            &dir,
            &[&e_good, &e_inc, &e_bad],
            AiReplayDetailTier::Tier1Summary,
            UiLang::Zh,
        )
        .unwrap();
        assert_eq!(res_local.exported_count, 1);
        assert_eq!(res_local.skipped_count, 2);
        assert!(res_local.target_dir.join("2026-12-06").join("good.json").is_file());
        assert!(!res_local.target_dir.join("2026-12-06").join("corrupted.json").exists());

        // 网页端 CombinedJson 导出同样只包含 1 局且 JSON 合法
        let res_web = export_sessions_for_web_ai_with_tier(
            &dir,
            &[&e_good, &e_inc, &e_bad],
            WebAiExportFormat::CombinedJson,
            AiReplayDetailTier::Tier1Summary,
            UiLang::Zh,
        )
        .unwrap();
        assert_eq!(res_web.exported_count, 1);
        assert_eq!(res_web.skipped_count, 2);
        let bundle: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&res_web.output_file).unwrap()).unwrap();
        assert_eq!(bundle["session_count"], 1);

        // 仅选损坏/不完整对局时应明确拦截报错
        let err = export_sessions_for_web_ai_with_tier(
            &dir,
            &[&e_inc, &e_bad],
            WebAiExportFormat::MarkdownPrompt,
            AiReplayDetailTier::Tier1Summary,
            UiLang::Zh,
        )
        .unwrap_err();
        assert!(err.contains("不完整") || err.contains("损坏"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_beam_l2_digest_uses_na_and_handles_endpoint_kill_empty_proj_and_stale_cleanup() {
        let dir = std::env::temp_dir().join(format!(
            "kovaaks_beam_l2_fix_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let sessions_dir = dir.join("sessions").join("2026-12-06");
        fs::create_dir_all(&sessions_dir).unwrap();

        let mut rep = AiCoachSessionReport {
            schema_version: "1.0.0".to_string(),
            ..Default::default()
        };
        rep.session_meta.scenario_name = "Air CELESTIAL No UFO Medium".to_string();
        rep.session_meta.timestamp_utc = "2026-12-06T14:31:19Z".to_string();
        rep.session_meta.duration_sec = 4.0;
        rep.session_meta.integrity_check = crate::types::IntegrityCheck {
            incomplete_frame_data: false,
            perf_file_matched: true,
            official_shots_fired: 400,
            telemetry_shots_fired: 400,
            official_shots_hit: 200,
            telemetry_shots_hit: 200,
            official_score: 800.0,
            ..Default::default()
        };
        rep.overall_summary.accuracy_pct = 50.0;
        rep.overall_summary.kills_total = 1;
        rep.is_beam_tracking_session = true;
        rep.replay_file = Some("air_beam.replay.json".to_string());

        let rep_path = sessions_dir.join("air_beam.json");
        fs::write(&rep_path, serde_json::to_string(&rep).unwrap()).unwrap();

        // 构造无有效靶标投影（primary_uid = 0 且 target_catalog 为空）但终点 t=4000ms 有击杀的回放侧车
        let seq = SessionReplayData {
            source_start_ms: None,
            replay_version: crate::types::REPLAY_SCHEMA_VERSION.to_string(),
            scenario_name: "Air CELESTIAL No UFO Medium".to_string(),
            session_start_utc_ms: 1_796_567_479_000,
            duration_ms: 4_000,
            base_interval_ms: 8,
            cam_origin_cm: [0, 0, 100],
            cam_keys: vec![(0, [0, 0, 100])],
            target_catalog: vec![],
            frames: vec![
                crate::types::ReplayFrameTuple(0, 0, 0, 0, vec![], vec![]),
                crate::types::ReplayFrameTuple(2000, 0, 10, 0, vec![], vec![]),
                crate::types::ReplayFrameTuple(2000, 0, 20, 0, vec![], vec![]),
            ],
            events: vec![crate::types::ReplayCombatEvent {
                t_offset_ms: 4_000,
                event_kind: 2,
                target_uid: 1,
                plane_du_mm: 0,
                plane_dv_mm: 0,
                pitch_centi_deg: 0,
                yaw_centi_deg: 0,
            }],
            is_truncated_window: false,
            map_boxes: Vec::new(),
            count_timeline: None,
        };
        fs::write(
            sessions_dir.join("air_beam.replay.json"),
            serde_json::to_string(&seq).unwrap(),
        )
        .unwrap();

        let entry = SessionSummaryEntry {
            goal_evidence: None,
            file_name: "air_beam.json".to_string(),
            path: rep_path.clone(),
            scenario_name: "Air CELESTIAL No UFO Medium".to_string(),
            scenario_hash: "h".to_string(),
            timestamp_utc: "2026-12-06T14:31:19Z".to_string(),
            epoch_ms: 1_796_567_479_000,
            date_label: "2026-12-06 14:31".to_string(),
            date_day: "2026-12-06".to_string(),
            category: ScenarioCategory::Tracking,
            coordinate_system: "view_aligned_target_plane_normalized_uv".to_string(),
            is_backfill: false,
            is_synthetic: false,
            is_empty_run: false,
            is_incomplete: false,
            had_pause: false,
            score_known: true,
            accuracy_pct: 50.0,
            official_score: 800.0,
            kills_total: 1,
            avg_ttk_ms: 4000.0,
            on_target_initial_pct: 0.0,
            overshoot_pct: 0.0,
            ldlj: -14.0,
            path_eff_pct: 0.0,
            max_on_target_streak_ms: 500.0,
            sector_settings: None,
            modified_epoch_secs: 0,
            duration_sec: 4.0,
            cm_per_360: None,
        };

        let res = export_sessions_to_ai_coach_with_tier(
            &dir,
            &[&entry],
            AiReplayDetailTier::Tier2KeyReplay,
            UiLang::Zh,
        )
        .unwrap();
        assert_eq!(res.exported_count, 1);
        let exported_file = res.target_dir.join("2026-12-06").join("air_beam.json");
        let j: Value = serde_json::from_str(&fs::read_to_string(&exported_file).unwrap()).unwrap();
        // #11: L2 移除悬空 replay_file 并标明嵌入式摘要状态
        assert!(j.get("replay_file").is_none(), "L2 不应保留悬空 replay_file");
        assert_eq!(j["replay_digest_status"], "embedded");
        let digest = j["replay_ai_digest"].as_str().unwrap();
        // #1: 光束局分窗 hits/misses 必须输出 NA 而非 0,0
        assert!(digest.contains(",NA,NA"), "光束分窗应标 NA: {}", digest);
        assert!(!digest.contains(",0,0\n"), "光束分窗不得把未记录逐发输出为 0,0");
        // #8b: 最后一个 2s 窗口包含右端点 t=4000ms 的击杀
        assert!(digest.contains("2-4s,"), "应包含末窗 2-4s");
        assert!(digest.contains(",1,NA,NA"), "末窗应计入 t=4000ms 的击杀: {}", digest);
        // #15: 无有效投影时不得输出 0.0% 或 "All sampled frames stayed within <=1.05R"
        assert!(digest.contains(",NA,") , "无有效投影时在靶率应标 NA");
        assert!(!digest.contains("All sampled frames stayed within <=1.05R"));
        assert!(digest.contains("No valid target projections in sampled frames"));

        // #12: 当同一对局后续被判不完整重导时，应清理旧坏导出并从 manifest 移除
        rep.session_meta.integrity_check.telemetry_shots_fired = 399;
        fs::write(&rep_path, serde_json::to_string(&rep).unwrap()).unwrap();
        let mut entry_bad = entry.clone();
        entry_bad.is_incomplete = true;
        let _ = export_sessions_to_ai_coach_with_tier(
            &dir,
            &[&entry_bad],
            AiReplayDetailTier::Tier2KeyReplay,
            UiLang::Zh,
        );
        assert!(!exported_file.exists(), "被新规则拒绝的旧导出文件应被清理");
        let manifest_raw = fs::read_to_string(res.target_dir.join("manifest.json")).unwrap();
        assert!(!manifest_raw.contains("air_beam.json"), "manifest 应移除已失效的旧导出");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn refused_source_delete_preserves_replay_export_and_ledger() {
        let dir = crate::temp_util::StagingTempDir::with_prefix("kw-delete-guard-").unwrap();
        let entry = mk_entry(dir.path(), "2026-12-06", "changed.json", "Demo");
        let replay = entry.path.with_extension("replay.json");
        fs::write(&replay, serde_json::to_vec(&SessionReplayData::default()).unwrap()).unwrap();
        let export = export_sessions_to_ai_coach(dir.path(), &[&entry]).unwrap();
        let exported = export.target_dir.join(canonical_session_key(&entry));
        let state = ai_coach_dir_for_save_dir(dir.path()).join("state/coach_state.json");
        let previous = fs::read(&state).unwrap();
        fs::write(&entry.path, r#"{"notes":"keep"}"#).unwrap();
        assert!(delete_sessions_from_ai_coach(dir.path(), &[&entry]).is_err());
        assert!(entry.path.is_file() && replay.is_file() && exported.is_file());
        assert_eq!(fs::read(state).unwrap(), previous);
    }

    #[test]
    fn delete_ignores_foreign_report_and_replay_references() {
        let dir = temp_dir_for_test("foreign_replay");
        let keep = mk_entry(&dir, "2026-12-06", "keep.json", "Keep");
        let replay = keep.path.with_extension("replay.json");
        fs::write(&replay, "{}").unwrap();
        for name in ["keep.json", "keep.replay.json"] {
            let entry = mk_entry(&dir, "2026-12-06", "delete.json", "Delete");
            let mut report: AiCoachSessionReport =
                serde_json::from_slice(&fs::read(&entry.path).unwrap()).unwrap();
            report.replay_file = Some(name.to_owned());
            fs::write(&entry.path, serde_json::to_vec(&report).unwrap()).unwrap();
            delete_sessions_from_ai_coach(&dir, &[&entry]).unwrap();
            assert!(keep.path.is_file() && replay.is_file());
            assert!(!entry.path.exists());
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn test_delete_sessions_from_ai_coach_removes_source_replay_and_exported_manifest_entries() {
        let save_dir = temp_dir_for_test("ai_coach_delete_sessions");
        let e1 = mk_entry(&save_dir, "2026-12-06", "del_run_1.json", "Air CELESTIAL No UFO Medium");
        let e2 = mk_entry(&save_dir, "2026-12-06", "keep_run_2.json", "Air CELESTIAL No UFO Medium");

        // 为 del_run_1 补充回放侧车，并先导出两局使 exported_sessions 与 manifest.json 均存在记录
        let sidecar1 = e1.path.parent().unwrap().join("del_run_1.replay.json");
        fs::write(&sidecar1, serde_json::to_vec(&SessionReplayData::default()).unwrap()).unwrap();
        let res_exp = export_sessions_to_ai_coach_with_tier(
            &save_dir,
            &[&e1, &e2],
            AiReplayDetailTier::Tier1Summary,
            UiLang::Zh,
        )
        .unwrap();
        assert_eq!(res_exp.exported_count, 2);

        let exported1 = res_exp.target_dir.join("2026-12-06").join("del_run_1.json");
        let exported2 = res_exp.target_dir.join("2026-12-06").join("keep_run_2.json");
        assert!(exported1.is_file());
        assert!(exported2.is_file());

        // 删除 e1 后应同时删除原始 JSON、.replay.json、exported 副本并更新 manifest/coach_state
        let del_res = delete_sessions_from_ai_coach(&save_dir, &[&e1]).unwrap();
        assert_eq!(del_res.deleted_sessions, 1);
        assert_eq!(del_res.deleted_files, 2);
        assert!(!e1.path.exists());
        assert!(!sidecar1.exists());
        assert!(!exported1.exists());
        assert!(e2.path.is_file());
        assert!(exported2.is_file());

        let manifest_raw = fs::read_to_string(res_exp.target_dir.join("manifest.json")).unwrap();
        assert!(!manifest_raw.contains("del_run_1.json"));
        assert!(manifest_raw.contains("keep_run_2.json"));

        // 再删除最后一局 e2 后，空的 sessions/2026-12-06 日期目录应被一并清理
        let del_res2 = delete_sessions_from_ai_coach(&save_dir, &[&e2]).unwrap();
        assert_eq!(del_res2.deleted_sessions, 1);
        assert!(!e2.path.exists());
        assert!(!save_dir.join("sessions").join("2026-12-06").exists());

        let _ = fs::remove_dir_all(&save_dir);
    }

    #[test]
    fn test_nav_badge_pending_count_watermark() {
        let save_dir = temp_dir_for_test("nav_badge_count");
        let mut e_old = mk_entry(&save_dir, "2026-12-06", "old.json", "Tile Frenzy");
        e_old.epoch_ms = 1_000;
        let mut e_new = mk_entry(&save_dir, "2026-12-06", "new.json", "Tile Frenzy");
        e_new.epoch_ms = 2_000;
        let mut e_inc = mk_entry(&save_dir, "2026-12-06", "inc.json", "Tile Frenzy");
        e_inc.epoch_ms = 5_000;
        e_inc.is_incomplete = true;
        let mut e_syn = mk_entry(&save_dir, "2026-12-06", "syn.json", "Tile Frenzy");
        e_syn.epoch_ms = 6_000;
        e_syn.is_synthetic = true;
        let mut e_empty = mk_entry(&save_dir, "2026-12-06", "empty.json", "Tile Frenzy");
        e_empty.epoch_ms = 7_000;
        e_empty.is_empty_run = true;

        let sessions = vec![e_old, e_new, e_inc, e_syn, e_empty];
        let page = CoachExportPage::default();
        assert_eq!(page.count_pending_unexported(&sessions), 2);
        assert_eq!(page.latest_pending_epoch_ms(&sessions), 2_000);
        assert_eq!(page.count_nav_badge_pending(&sessions, 0), 2);
        assert_eq!(page.count_nav_badge_pending(&sessions, 1_500), 1);
        assert_eq!(page.count_nav_badge_pending(&sessions, 2_000), 0);

        let _ = fs::remove_dir_all(&save_dir);
    }

// Rating V2 remains a consumer of the objective contract. Exercise the real
// disk exporters under a private staging directory, including the replay DTO.
mod rating_engine_isolation {
    use super::*;
    use crate::gui::rating_engine::History;
    use crate::types::{ReplayFrameTuple, SensitivityMeta, ShotEventRecord};

    const FORBIDDEN: &[&str] = &[
        "overall_score", "overall_grade", "rating", "rating_v2", "ability_scores",
        "ability_confidence", "ability_estimate", "effective_days", "ci95",
        "tension_index", "segment_tension", "hand_tension", "sweet_spot", "optimal_cm",
        "optimal_cm_per_360", "recommended_band_cm", "kinematic_loss", "pivot_fault_detected",
        "quad_a", "quad_b", "quad_c", "sens_recommendation", "score_preview",
        "local_score_preview",
        "score_items", "coach_feedback", "recommended_sens", "next_session_goal",
        "local_insights", "in_app_score", "评分", "甜点", "推荐",
    ];

    fn objective(value: &Value) {
        match value {
            Value::Object(fields) => {
                for (key, child) in fields {
                    assert!(!FORBIDDEN.contains(&key.as_str()), "unexpected field {key}");
                    objective(child);
                }
            }
            Value::Array(items) => items.iter().for_each(objective),
            Value::String(text) => {
                assert!(!text.contains("V2_INJECTED"));
                for key in FORBIDDEN {
                    assert!(!text.contains(&format!("\"{key}\":")), "embedded {key}");
                }
            }
            _ => {}
        }
    }

    fn read(path: &Path) -> Value {
        serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
    }

    fn fixture(entry: &SessionSummaryEntry) -> AiCoachSessionReport {
        let mut report: AiCoachSessionReport = serde_json::from_value(read(&entry.path)).unwrap();
        report.session_meta.scenario_hash.clone_from(&entry.scenario_hash);
        let ic = &mut report.session_meta.integrity_check;
        ic.official_score = 123.5;
        ic.official_shots_fired = 100;
        ic.telemetry_shots_fired = 100;
        ic.official_shots_hit = 80;
        ic.telemetry_shots_hit = 80;
        report.overall_summary.accuracy_pct = 80.;
        report.session_meta.sensitivity = Some(SensitivityMeta {
            cm_per_360: 32., empirical_cm_per_360: 31.5, ..Default::default()
        });
        report.tracking_analysis.applicable = true;
        report.tracking_analysis.velocity_gain_p25_p75 = Some([0., 0.]);
        report.flick_kinetics.total_flicks_analyzed = 40;
        report.flick_kinetics.avg_flick_angle_deg = 4.;
        report.flick_kinetics.initial_landing_classification_pct.on_target_initial = 100.;
        report.shot_events = vec![ShotEventRecord {
            flick_angle_deg: 4., landing_ratio: 0.875, ..Default::default()
        }; 40];
        report.intra_run_fatigue_segments.push(Default::default());
        fs::write(&entry.path, serde_json::to_vec(&report).unwrap()).unwrap();
        let replay = SessionReplayData {
            scenario_name: entry.scenario_name.clone(),
            session_start_utc_ms: crate::gui::data::parse_timestamp_utc_to_epoch_ms(&entry.timestamp_utc).unwrap() as i64,
            duration_ms: 60_000,
            frames: vec![
                ReplayFrameTuple(0, 0, 0, 0, vec![], vec![]),
                ReplayFrameTuple(60_000, 0, 0, 0, vec![], vec![]),
            ],
            ..Default::default()
        };
        let mut data = serde_json::to_value(replay).unwrap();
        data["score_preview"] = serde_json::json!([{"rating_v2":"V2_INJECTED"}]);
        data["local_score_preview"] = serde_json::json!({
            "schema_version": 1, "source_kind": 1, "scenario_hash": "V2_INJECTED",
            "opening_score": 0.0, "final_observed_score": 123.5,
            "trim_head_ms": 0, "segments": [], "invalid_spans": []
        });
        fs::write(entry.path.with_extension("replay.json"), serde_json::to_vec(&data).unwrap()).unwrap();
        report
    }

    #[test]
    fn score_preview_is_local_even_for_tier3_replay() {
        let tmp = crate::temp_util::StagingTempDir::with_prefix("kw-preview-").unwrap();
        let entry = mk_entry(tmp.path(), "2026-11-28", "run.json", "Tile Frenzy");
        fixture(&entry);
        let source = entry.path.with_extension("replay.json");
        let before = read(&source);
        let local: crate::types::LocalReplaySidecar = serde_json::from_value(before.clone()).unwrap();
        assert!(local.local_score_preview.is_some());
        let mut nested = serde_json::json!([{"local_score_preview": before["local_score_preview"]}]);
        super::super::objective::strip_subjective_fields_from_json_value(&mut nested);
        assert_eq!(nested, serde_json::json!([{}]));
        let root = export_sessions_to_ai_coach_with_tier(
            tmp.path(), &[&entry], AiReplayDetailTier::Tier3FullTrajectory, UiLang::Zh,
        ).unwrap().target_dir;
        let exported = read(&root.join(canonical_session_key(&entry)).with_extension("replay.json"));
        assert!(exported.get("local_score_preview").is_none());
        assert_eq!(exported["frames"], before["frames"]);
        assert_eq!(read(&source), before);
    }

    // E08: preserve legitimate zeros and physical measurements at every tier.
    fn measurements(v: &Value) {
        objective(v);
        assert_eq!(v["session_meta"]["integrity_check"]["official_score"], 123.5);
        assert_eq!(v["session_meta"]["sensitivity"]["cm_per_360"], 32.);
        assert_eq!(v["session_meta"]["sensitivity"]["empirical_cm_per_360"], 31.5);
        assert_eq!(v["tracking_analysis"]["velocity_gain_mean"], 0.);
        assert_eq!(v["tracking_analysis"]["velocity_gain_p25_p75"], serde_json::json!([0.,0.]));
    }

    fn exports(dir: &Path, entry: &SessionSummaryEntry) -> Vec<Value> {
        use AiReplayDetailTier::*;
        let mut snapshots = Vec::new();
        for tier in [Tier1Summary, Tier2KeyReplay, Tier3FullTrajectory] {
            let root = export_sessions_to_ai_coach_with_tier(dir, &[entry], tier, UiLang::En).unwrap().target_dir;
            let path = root.join(canonical_session_key(entry));
            let local = read(&path);
            measurements(&local);
            match tier {
                Tier1Summary => assert_eq!(local["replay_digest_status"], "omitted_tier1"),
                Tier2KeyReplay => assert_eq!(local["replay_digest_status"], "embedded"),
                Tier3FullTrajectory => {
                    assert_eq!(local["replay_digest_status"], "embedded_with_sidecar");
                    let replay = read(&path.with_extension("replay.json"));
                    objective(&replay);
                    assert!(replay.get("local_score_preview").is_none());
                    assert_eq!(replay["frames"].as_array().unwrap().len(), 2);
                    snapshots.push(replay);
                }
            }
            if tier != Tier1Summary {
                assert!(!local["replay_ai_digest"].as_str().unwrap().is_empty());
                let csv = local["shot_events_compact_csv"].as_str().unwrap();
                assert!(csv.lines().any(|line| line.split(',').nth(13) == Some("0.88")));
            }
            snapshots.push(local);
            let web = export_sessions_for_web_ai_with_tier(
                dir, &[entry], WebAiExportFormat::CombinedJson, tier, UiLang::En,
            ).unwrap();
            let mut bundle = read(&web.output_file);
            objective(&bundle);
            measurements(&bundle["sessions"][0]);
            // The envelope records wall time independently of the report.
            assert!(bundle.as_object_mut().unwrap().remove("exported_at_utc").is_some());
            snapshots.push(bundle);
        }
        snapshots
    }

    #[test]
    fn e01_e02_e03_e04_e05_e08_e09_objective_payloads_ignore_changed_rating_parameters() {
        let tmp = crate::temp_util::StagingTempDir::with_prefix("kw-rating-isolation-").unwrap();
        let entry = mk_entry(tmp.path(), "2026-11-28", "run.json", "Tile Frenzy");
        let report = fixture(&entry);
        let source = read(&entry.path);
        measurements(&source);
        assert_eq!(source["shot_events"][0]["landing_ratio"], 0.875);
        let mut history = History::default();
        for d in 0..7 {
            for i in 0..3 {
                let mut run = report.clone();
                run.session_meta.timestamp_utc = format!("2026-11-{:02}T12:0{i}:00Z", 22+d);
                if d == 6 {
                    run.session_meta.integrity_check.telemetry_shots_hit = 96;
                    run.session_meta.integrity_check.official_shots_hit = 96;
                    run.overall_summary.accuracy_pct = 96.;
                }
                history.push(&run);
            }
        }
        let rate = |half_life| history.evaluate(None, half_life, || false).unwrap().axes[0].score.unwrap();
        let old_score = rate(28.);
        let before = exports(tmp.path(), &entry);
        assert_ne!(old_score, rate(1.));
        assert_eq!(before, exports(tmp.path(), &entry));
        assert_eq!(source, read(&entry.path));
        assert_eq!(source, serde_json::to_value(report).unwrap());
    }

    #[test]
    fn e07_nested_injection_in_shot_dto_and_recursive_legacy_fields() {
        let tmp = crate::temp_util::StagingTempDir::with_prefix("kw-rating-inject-").unwrap();
        let entry = mk_entry(tmp.path(), "2026-11-28", "run.json", "Tile Frenzy");
        fixture(&entry);
        let mut raw = read(&entry.path);
        raw["shot_events"][0]["annotations"] = serde_json::json!([
            [{"rating_v2":"V2_INJECTED", "ability_scores":[99], "sweet_spot":35, "recommended_band_cm":[30,40]}]
        ]);
        raw["intra_run_fatigue_segments"][0]["overall_score"] = Value::from("V2_INJECTED");
        raw["intra_run_fatigue_segments"][0]["hand_tension"] = Value::from("V2_INJECTED");
        fs::write(&entry.path, serde_json::to_vec(&raw).unwrap()).unwrap();
        exports(tmp.path(), &entry);
    }

    #[test]
    fn e07_main_report_dto_rejects_unknown_nested_scores() {
        let tmp = crate::temp_util::StagingTempDir::with_prefix("kw-rating-dto-").unwrap();
        let entry = mk_entry(tmp.path(), "2026-11-28", "run.json", "Tile Frenzy");
        fixture(&entry);
        let original = read(&entry.path);
        let mut injected = original.clone();
        for &key in FORBIDDEN {
            injected["intra_run_fatigue_segments"][0][key] = Value::from("V2_INJECTED");
        }
        let typed: AiCoachSessionReport = serde_json::from_value(injected).unwrap();
        assert_eq!(serde_json::to_value(typed).unwrap(), original);
    }

    // This additional adversarial case bypasses the typed report writer. Unlike
    // shot_events, fatigue segments are copied directly out of the raw Value.
    // Keep a runnable reproducer until the export implementation can be changed.
    #[test]
    fn e07_raw_fatigue_extension_must_not_bypass_the_report_dto() {
        let tmp = crate::temp_util::StagingTempDir::with_prefix("kw-rating-raw-").unwrap();
        let entry = mk_entry(tmp.path(), "2026-11-28", "run.json", "Tile Frenzy");
        fixture(&entry);
        let mut raw = read(&entry.path);
        raw["intra_run_fatigue_segments"][0]["rating_v2"] = Value::from("V2_INJECTED");
        fs::write(&entry.path, serde_json::to_vec(&raw).unwrap()).unwrap();
        exports(tmp.path(), &entry);
    }
}
