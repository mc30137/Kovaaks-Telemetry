"""Reproduce Coach context estimates with tiktoken==0.12.0/o200k_base.

Run in the project root: python qa/coach_token_audit.py --base 187a879a7a0b2ec609ec307b45187be0f6565c25
No network/game data; git baseline files and three deterministic synthetic L2 reports only.
Tokenizer vocabulary may require its normal one-time download.
"""
import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import shutil

BASE = "187a879a7a0b2ec609ec307b45187be0f6565c25"
ROOT = Path(__file__).resolve().parents[1]
TEMPLATE = "assets/ai_coach_template"


def fixture(i):
    # 30 two-second rhythm buckets and 4 six-sample miss slices, representative L2 compact digest,
    # with synthetic numeric values; no L3 stream, no actual user/game record.
    rhythm = ["- 2s rhythm: t,shots,hits,score"]
    for j in range(30):
        rhythm.append(f"{2*j},{4+j%3},{3+j%3},{(j+1)*40}")
    rhythm.append("- Key misses: t_ms, u/R, v/R, r, aim_deg_s, target_deg_s")
    for miss in range(4):
        rhythm.append(f"Miss #{miss+1} @ {8+miss*12}.1s")
        for offset in (-320,-160,-80,-40,-16,0):
            rhythm.append(f"{offset},{(offset+320)/500:.3f},0.130,{0.7+(offset+320)/900:.3f},56.0,21.0")
    beam = i == 2
    return {
        "schema_version":"1.0.0", "export_replay_tier":"L2", "replay_digest_status":"embedded",
        "replay_ai_digest":"\n".join(rhythm),
        "session_meta":{"scenario_name":"Smoothbot synthetic workload" if beam else "Pasu synthetic workload",
            "scenario_hash":"token-benchmark-not-real", "timestamp_utc":1760000000000+i*60000,
            "duration_sec":60.0,"scenario_budget_sec":60.0,"sampling_rate_hz":499.5,"raw_input_rate_hz":952.0,
            "integrity_check":{"perf_file_matched":True,"official_score":1180+i*22,"official_shots_fired":200,
            "official_shots_hit":172+i,"telemetry_shots_fired":200,"telemetry_shots_hit":172+i}},
        "overall_summary":{"accuracy_pct":86+i*.5,"kills_total":80+i,"avg_ttk_ms":650.0,"median_ttk_ms":600.0,"p90_ttk_ms":900.0},
        "is_beam_tracking_session":beam,
        "accuracy_heatmap":{"coordinate_system":"view_aligned_target_plane_normalized_uv","primary_collider_kind":0,"primary_target_aspect":1,
            "hit_centroid":{"u":.02,"v":.05},"miss_centroid":{"u":1.04,"v":-.15},
            "radial_zone_pct":{"bullseye_0_to_0.33":30,"inner_ring_0.33_to_0.66":35,"outer_edge_0.66_to_1.0":21,
                               "near_miss_1.0_to_1.5":12,"far_miss_gt_1.5":2}},
        "flick_kinetics":{"total_flicks_analyzed":0 if beam else 200,
            "initial_landing_classification_pct":{"on_target_initial":70,"overshoot":20,"undershoot":10},
            "avg_overshoot_magnitude_deg":2.3,"avg_undershoot_magnitude_deg":1.8},
        "reaction_time_funnel_ms":{"ttfm_visual_confirmation_avg":180,"primary_flick_transit_avg":110,
            "micro_correction_avg":45,"trigger_confirmation_delay_avg":25,"total_ttfs_avg":360},
        "tracking_analysis":{"applicable":beam,"velocity_gain_mean":.95,"time_on_target_pct":86,
            "steady_state_rmse_deg":.22,"reversal_reaction_latency_ms_avg":100,"max_on_target_streak_ms":2000},
        "smoothness_and_mechanics":{"log_dimensionless_jerk_avg":-4.1,"velocity_cv_steady":.25,"high_freq_tremor_8_25hz_power_ratio":.12,
            "avg_angular_velocity_deg_s":80,"max_angular_velocity_deg_s":450,"click_disturbance":{"avg_pre_click_12ms_drift_norm":.06,
            "click_tension_induced_misses_count":2,"dominant_pull_direction":"right"}},
        "target_switching":{"avg_path_efficiency_ratio":.8,"avg_overkill_stop_delay_ms":35,"nearest_neighbor_selection_optimality_pct":75},
        "intra_run_fatigue_segments":[{"window_sec":f"{j*20}-{(j+1)*20}","acc_pct":88-j,"avg_ttk_ms":640+j*10,"ldlj":-4.1} for j in range(3)],
    }


def setup(root, base=None):
    paths=[p.name for p in (ROOT/TEMPLATE).glob("*.py")]+["AGENTS.md","CLAUDE.md","DATA_SCHEMA.md","RESEARCH_PROTOCOL.md"]
    for name in paths:
        if base:
            r=subprocess.run(["git","show",f"{base}:{TEMPLATE}/{name}"],cwd=ROOT,capture_output=True)
            if r.returncode:
                if name in ("training_goals.py","RESEARCH_PROTOCOL.md"):continue
                raise RuntimeError(r.stderr.decode(errors="replace"))
            (root/name).write_bytes(r.stdout)
        else:
            shutil.copyfile(ROOT/TEMPLATE/name,root/name)
    for name in ("kovaaks_mcp_server.py","kovaaks_mcp_replay.py"):
        (root/name).write_bytes(subprocess.check_output(["git","show",f"{base}:{name}"],cwd=ROOT) if base else (ROOT/name).read_bytes())
    (root/"exported_sessions").mkdir();(root/"state").mkdir()
    (root/"state/coach_state.json").write_text('{"schema_version":1,"analyzed":{},"exported":{}}',encoding="utf-8")
    for i in range(3):
        (root/"exported_sessions"/f"run{i}.json").write_text(json.dumps(fixture(i)),encoding="utf-8")


def run(root,args):
    env={**os.environ,"PYTHONIOENCODING":"utf-8","KOVAAKS_PROJECT_ROOT":str(root)}
    p=subprocess.run([sys.executable,*args],cwd=root,env=env,capture_output=True,text=True,encoding="utf-8",check=True)
    return p.stdout.replace(str(root),"<WORKSPACE>").replace(str(root).replace("\\","\\\\"),"<WORKSPACE>")


def main():
    import tiktoken
    parser=argparse.ArgumentParser(description=__doc__);parser.add_argument("--base",default=BASE);args=parser.parse_args()
    enc=tiktoken.get_encoding("o200k_base")
    def count(s):return len(enc.encode(s,disallowed_special=()))
    def read(p):return p.read_text(encoding="utf-8-sig")
    with tempfile.TemporaryDirectory() as tmp:
        old=Path(tmp)/"old";new=Path(tmp)/"new";old.mkdir();new.mkdir();setup(old,args.base);setup(new)
        a0,a1=read(old/"AGENTS.md"),read(new/"AGENTS.md")
        data0,data1=read(old/"DATA_SCHEMA.md"),read(new/"DATA_SCHEMA.md")
        research=read(new/"RESEARCH_PROTOCOL.md")
        full_args=["ac_brief.py","--exported","--no-mark","--last","3"]
        daily0=run(old,full_args);daily1=run(new,full_args+["--compact"]);full1=run(new,full_args)
        # Explicit full replay retains embedded evidence in both versions.
        mcp_base="import json,kovaaks_mcp_server as m; print(json.dumps(m.read_telemetry_data('exported_sessions/run0.json'%s),ensure_ascii=False,separators=(',',':')))"
        m0=run(old,["-c",mcp_base%""]);m1=run(new,["-c",mcp_base%",summary_only=True"]);mfull=run(new,["-c",mcp_base%""])
        for text in (daily0,daily1,full1):
            assert text.count("已导出 Route 3 遥测复盘简报")==3,text[:200]
        assert "Miss #1" in daily0 and "Miss #1" in full1 and "Miss #1" not in daily1
        assert json.loads(m0)["status"]==json.loads(m1)["status"]=="ok"
        def row(old,new):
            return dict(before=count(old),after=count(new),before_bytes=len(old.encode()),after_bytes=len(new.encode()))
        print(json.dumps({"baseline":args.base,"tokenizer":"tiktoken 0.12.0 o200k_base; one entry file; exclude conversation/tool schemas/actual agent billing; path normalized",
            "entry_AGENTS_or_CLAUDE":row(a0,a1),
            "both_entry_files":row(a0+read(old/"CLAUDE.md"),a1+read(new/"CLAUDE.md")),
            "DATA_SCHEMA":row(data0,data1),
            "research_protocol_tokens":count(research),
            "three_daily_briefs":row(daily0,daily1),
            "three_full_briefs":row(daily0,full1),
            "daily_entry_plus_three_briefs":row(a0+daily0,a1+daily1),
            "deep_entry_schema_three_full_briefs":row(a0+data0+daily0,a1+research+data1+full1),
            "mcp_one_summary":row(m0,m1),
            "mcp_one_full_default":row(m0,mfull)},ensure_ascii=False,indent=2))


if __name__=="__main__":main()
