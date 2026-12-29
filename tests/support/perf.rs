// ---- protobuf 编码辅助（仅夹具使用，与 `performance.proto` v1 的字段编号一致） ----

fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let mut byte = (v & 0x7F) as u8;
        v >>= 7;
        if v != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if v == 0 {
            break;
        }
    }
}

pub(super) fn put_varint_field(out: &mut Vec<u8>, field: u32, v: u64) {
    put_varint(out, u64::from(field) << 3);
    put_varint(out, v);
}

pub(super) fn put_bytes_field(out: &mut Vec<u8>, field: u32, data: &[u8]) {
    put_varint(out, (u64::from(field) << 3) | 2);
    put_varint(out, data.len() as u64);
    out.extend_from_slice(data);
}

pub(super) fn put_fixed32_field(out: &mut Vec<u8>, field: u32, value: f32) {
    put_varint(out, (u64::from(field) << 3) | 5);
    out.extend_from_slice(&value.to_le_bytes());
}

/// 事件元组：`(事件源相对秒, 开火, 命中, 未命中, 击杀, 得分增量)`。
pub(super) type Event = (f32, u32, u32, u32, u32, f32);

/// 构造完整 `.perf` 字节流：头部（场景名/时间戳/预算与时间缩放）+ 逐事件消息。
pub(super) fn build_perf(
    scenario: &str,
    duration_in_game_sec: f32,
    time_scale: f32,
    events: &[Event],
) -> Vec<u8> {
    let mut header = Vec::new();
    put_bytes_field(&mut header, 1, scenario.as_bytes());
    put_varint_field(&mut header, 3, 1_765_360_800_000);
    let mut params = Vec::new();
    put_fixed32_field(&mut params, 1, duration_in_game_sec);
    put_fixed32_field(&mut params, 10, time_scale);
    put_bytes_field(&mut header, 5, &params);

    let mut blob = Vec::new();
    put_bytes_field(&mut blob, 1, &header);
    for &(rel_sec, fired, hit, missed, kills, score) in events {
        let mut ev = Vec::new();
        put_fixed32_field(&mut ev, 1, rel_sec);
        for (field, count) in [(2u32, fired), (3, hit), (4, missed), (8, kills)] {
            if count > 0 {
                let mut payload = Vec::new();
                put_varint_field(&mut payload, 1, u64::from(count));
                put_bytes_field(&mut ev, field, &payload);
            }
        }
        if score != 0.0 {
            let mut payload = Vec::new();
            put_fixed32_field(&mut payload, 1, score);
            put_bytes_field(&mut ev, 7, &payload);
        }
        put_bytes_field(&mut blob, 2, &ev);
    }
    blob
}
