//! 无线音频外设与键鼠的 HID 电量查询帧构造与响应解析。

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HidBatteryKind {
    Logitech,
    Mchose,
    Rog,
    RazerMouse,
    RazerHeadset,
    AtkMouse,
    AtkHeadset,
    Inphic9,
    Inphic10,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HidBatteryValue {
    pub percent: u8,
    pub charging: Option<bool>,
}

/// 逐字节回绕累加校验和。
pub fn sum(bytes: &[u8]) -> u8 {
    bytes.iter().copied().fold(0u8, u8::wrapping_add)
}

fn xor(bytes: &[u8]) -> u8 {
    bytes.iter().copied().fold(0u8, |acc, byte| acc ^ byte)
}

/// 将雷蛇 0..=255 原始电量换算为 0..=100 百分比。
pub fn razer_percent(raw: u8) -> u8 {
    ((f64::from(raw) * 100.0) / 255.0).round() as u8
}

/// 构造指定协议的 HID 电量查询帧；主动推送或专用协议返回 `None`。
pub fn query(kind: HidBatteryKind, sequence: u8, field: u8) -> Option<Vec<u8>> {
    match kind {
        HidBatteryKind::Mchose => {
            let mut frame = vec![0u8; 20];
            frame[0] = 0x13;
            frame[1] = 0x4A;
            frame[2] = 1;
            frame[19] = sum(&frame[..19]);
            Some(frame)
        }
        HidBatteryKind::Rog => {
            let mut frame = vec![0u8; 64];
            frame[0] = 2;
            frame[1] = 0x12;
            frame[2] = 1;
            Some(frame)
        }
        HidBatteryKind::RazerMouse => {
            let mut frame = vec![0u8; 91];
            frame[2] = sequence;
            frame[6] = 2;
            frame[7] = 7;
            frame[8] = field;
            frame[89] = xor(&frame[3..89]);
            Some(frame)
        }
        HidBatteryKind::RazerHeadset => {
            let mut frame = vec![0u8; 64];
            frame[0] = 2;
            frame[1] = 0x80;
            frame[2] = 9;
            frame[5] = 0x50;
            frame[6] = 0x41;
            frame[7] = 8;
            frame[9] = 4;
            frame[10] = field;
            frame[12] = 1;
            frame[13] = 1;
            Some(frame)
        }
        HidBatteryKind::AtkMouse => {
            let mut frame = vec![0u8; 17];
            frame[0] = 8;
            frame[1] = 4;
            frame[16] = 0x49;
            Some(frame)
        }
        HidBatteryKind::AtkHeadset => {
            let mut frame = vec![0u8; 64];
            frame[0] = 0x55;
            frame[1] = 0x65;
            frame[2] = 1;
            Some(frame)
        }
        HidBatteryKind::Inphic9 => {
            let mut frame = vec![0u8; 33];
            frame[0] = 0x0C;
            frame[1] = 1;
            frame[2] = field;
            frame[4] = sequence;
            if field == 0xF0 {
                frame[5] = 1;
                frame[6] = 1;
                frame[7] = 0xFF;
            }
            Some(frame)
        }
        HidBatteryKind::Logitech | HidBatteryKind::Inphic10 => None,
    }
}

/// 解析指定协议的 HID 电量响应帧；校验不通过或电量越界返回 `None`。
pub fn parse(
    kind: HidBatteryKind,
    frame: &[u8],
    sequence: u8,
    field: u8,
) -> Option<HidBatteryValue> {
    match kind {
        HidBatteryKind::Mchose => {
            if frame.len() == 20
                && frame[0] == 0x13
                && frame[1] == 0x4A
                && frame[2] == 1
                && frame[3] == 0
                && frame[4] == 2
                && frame[19] == sum(&frame[..19])
            {
                let charging = match frame[6] {
                    0x10 => Some(true),
                    1 => Some(false),
                    _ => None,
                };
                battery_value(frame[5], charging)
            } else {
                None
            }
        }
        HidBatteryKind::Rog => {
            if frame.len() == 64 && frame[0] == 2 && frame[1] == 0x12 && frame[2] == 1 {
                battery_value(frame[6], None)
            } else {
                None
            }
        }
        HidBatteryKind::RazerMouse => {
            if frame.len() == 91
                && frame[0] == 0
                && frame[1] == 2
                && frame[2] == sequence
                && frame[6] >= 2
                && frame[7] == 7
                && frame[8] == field
                && frame[89] == xor(&frame[3..89])
            {
                let percent = if field == 0x80 {
                    razer_percent(frame[10])
                } else {
                    frame[10]
                };
                battery_value(percent, None)
            } else {
                None
            }
        }
        HidBatteryKind::RazerHeadset => {
            if frame.len() == 64
                && frame[0] == 2
                && frame[2] == 0x50
                && frame[3] == 0x49
                && frame[12] == field
                && frame[13] == 1
                && frame[14] == 1
            {
                battery_value(frame[15], None)
            } else {
                None
            }
        }
        HidBatteryKind::AtkMouse => {
            if frame.len() == 17 && frame[0] == 8 && frame[1] == 4 && sum(&frame[1..]) == 0x4D {
                let charging = match frame[7] {
                    0 => Some(false),
                    1 => Some(true),
                    _ => None,
                };
                battery_value(frame[6], charging)
            } else {
                None
            }
        }
        HidBatteryKind::AtkHeadset => {
            if frame.len() == 64
                && frame[0] == 0x55
                && frame[1] == 0x65
                && matches!(frame[3], 2 | 3 | 4 | 0x1A)
            {
                let charging = if frame[3] == 0x1A {
                    None
                } else {
                    Some(frame[3] == 3)
                };
                battery_value(frame[2], charging)
            } else {
                None
            }
        }
        HidBatteryKind::Inphic9 => {
            if frame.len() == 33
                && frame[0] == 0x0C
                && frame[1] == 1
                && frame[2] == 0x20
                && frame[4] == sequence
                && frame[6] != 0
                && frame[0x15] != 0
            {
                battery_value(frame[0x12], Some(frame[0x13] == 2))
            } else {
                None
            }
        }
        HidBatteryKind::Inphic10 => {
            if frame.len() == 5
                && frame[0] == 3
                && matches!(frame[1], 0x95 | 0x90 | 0x93 | 0x99 | 0x98 | 0x73)
                && frame[2] == 0x40
                && frame[3] == sequence
            {
                battery_value(frame[4], None)
            } else {
                None
            }
        }
        HidBatteryKind::Logitech => None,
    }
}

/// 校验罗技 HID++ 2.0 长报告帧头。
pub fn matches_logitech(frame: &[u8], slot: u8, feature: u8, function: u8) -> bool {
    frame.len() == 20
        && frame[0] == 0x11
        && frame[1] == slot
        && frame[2] == feature
        && frame[3] == function
}

/// 解析罗技 HID++ 2.0 电量响应帧（支持 unified 与 legacy 功能码）。
pub fn parse_logitech(
    frame: &[u8],
    slot: u8,
    feature: u8,
    unified: bool,
) -> Option<HidBatteryValue> {
    let function = if unified { 0x1E } else { 0x0E };
    if !matches_logitech(frame, slot, feature, function) {
        return None;
    }
    let charging = match frame[6] {
        0 | 3 => Some(false),
        1 | 2 | 4 => Some(true),
        _ => None,
    };
    battery_value(frame[4], charging)
}

fn battery_value(percent: u8, charging: Option<bool>) -> Option<HidBatteryValue> {
    (percent <= 100).then_some(HidBatteryValue { percent, charging })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers_compute_checksums_and_razer_percent() {
        assert_eq!(sum(&[0xFF, 2, 3]), 4);
        assert_eq!(xor(&[0xAA, 0x55, 0x0F]), 0xF0);
        assert_eq!(razer_percent(0), 0);
        assert_eq!(razer_percent(128), 50);
        assert_eq!(razer_percent(255), 100);
    }

    #[test]
    fn query_builds_expected_frames_for_all_kinds() {
        assert_eq!(query(HidBatteryKind::Logitech, 1, 0x21), None);
        assert_eq!(query(HidBatteryKind::Inphic10, 1, 0x21), None);

        let mchose = query(HidBatteryKind::Mchose, 1, 0x21).unwrap();
        assert_eq!(mchose.len(), 20);
        assert_eq!(&mchose[..3], &[0x13, 0x4A, 1]);
        assert_eq!(mchose[19], sum(&mchose[..19]));

        let rog = query(HidBatteryKind::Rog, 1, 0x21).unwrap();
        assert_eq!(rog.len(), 64);
        assert_eq!(&rog[..3], &[2, 0x12, 1]);

        let razer_mouse = query(HidBatteryKind::RazerMouse, 0x1F, 0x80).unwrap();
        assert_eq!(razer_mouse.len(), 91);
        assert_eq!(razer_mouse[2], 0x1F);
        assert_eq!(
            (razer_mouse[6], razer_mouse[7], razer_mouse[8]),
            (2, 7, 0x80)
        );
        assert_eq!(razer_mouse[89], xor(&razer_mouse[3..89]));

        let razer_headset = query(HidBatteryKind::RazerHeadset, 1, 0x21).unwrap();
        assert_eq!(razer_headset.len(), 64);
        assert_eq!(
            (
                razer_headset[0],
                razer_headset[1],
                razer_headset[2],
                razer_headset[5],
                razer_headset[6],
                razer_headset[7],
                razer_headset[9],
                razer_headset[10],
                razer_headset[12],
                razer_headset[13],
            ),
            (2, 0x80, 9, 0x50, 0x41, 8, 4, 0x21, 1, 1)
        );

        let atk_mouse = query(HidBatteryKind::AtkMouse, 1, 0x21).unwrap();
        assert_eq!(atk_mouse.len(), 17);
        assert_eq!((atk_mouse[0], atk_mouse[1], atk_mouse[16]), (8, 4, 0x49));

        let atk_headset = query(HidBatteryKind::AtkHeadset, 1, 0x21).unwrap();
        assert_eq!(atk_headset.len(), 64);
        assert_eq!(&atk_headset[..3], &[0x55, 0x65, 1]);

        let inphic9_default = query(HidBatteryKind::Inphic9, 3, 0x21).unwrap();
        assert_eq!(inphic9_default.len(), 33);
        assert_eq!(
            (
                inphic9_default[0],
                inphic9_default[1],
                inphic9_default[2],
                inphic9_default[4],
                inphic9_default[5],
            ),
            (0x0C, 1, 0x21, 3, 0)
        );

        let inphic9_f0 = query(HidBatteryKind::Inphic9, 5, 0xF0).unwrap();
        assert_eq!(&inphic9_f0[5..8], &[1, 1, 0xFF]);
    }

    #[test]
    fn parse_mchose_validates_checksum_charging_and_range() {
        let mut frame = [0u8; 20];
        frame[0] = 0x13;
        frame[1] = 0x4A;
        frame[2] = 1;
        frame[3] = 0;
        frame[4] = 2;
        frame[5] = 84;
        frame[6] = 0x10;
        frame[19] = sum(&frame[..19]);
        assert_eq!(
            parse(HidBatteryKind::Mchose, &frame, 1, 0x21),
            Some(HidBatteryValue {
                percent: 84,
                charging: Some(true),
            })
        );

        frame[6] = 1;
        frame[19] = sum(&frame[..19]);
        assert_eq!(
            parse(HidBatteryKind::Mchose, &frame, 1, 0x21),
            Some(HidBatteryValue {
                percent: 84,
                charging: Some(false),
            })
        );

        frame[6] = 0x99;
        frame[19] = sum(&frame[..19]);
        assert_eq!(
            parse(HidBatteryKind::Mchose, &frame, 1, 0x21),
            Some(HidBatteryValue {
                percent: 84,
                charging: None,
            })
        );

        // 坏校验和
        frame[19] = frame[19].wrapping_add(1);
        assert_eq!(parse(HidBatteryKind::Mchose, &frame, 1, 0x21), None);

        // 电量越界
        frame[5] = 101;
        frame[19] = sum(&frame[..19]);
        assert_eq!(parse(HidBatteryKind::Mchose, &frame, 1, 0x21), None);
    }

    #[test]
    fn parse_rog_validates_header_and_range() {
        let mut frame = [0u8; 64];
        frame[0] = 2;
        frame[1] = 0x12;
        frame[2] = 1;
        frame[6] = 65;
        assert_eq!(
            parse(HidBatteryKind::Rog, &frame, 1, 0x21),
            Some(HidBatteryValue {
                percent: 65,
                charging: None,
            })
        );

        frame[6] = 101;
        assert_eq!(parse(HidBatteryKind::Rog, &frame, 1, 0x21), None);
    }

    #[test]
    fn parse_razer_mouse_and_headset() {
        let mut mouse = [0u8; 91];
        mouse[0] = 0;
        mouse[1] = 2;
        mouse[2] = 0x1F;
        mouse[6] = 2;
        mouse[7] = 7;
        mouse[8] = 0x80;
        mouse[10] = 255;
        mouse[89] = xor(&mouse[3..89]);
        assert_eq!(
            parse(HidBatteryKind::RazerMouse, &mouse, 0x1F, 0x80),
            Some(HidBatteryValue {
                percent: 100,
                charging: None,
            })
        );

        // 坏校验和
        mouse[89] ^= 0x01;
        assert_eq!(parse(HidBatteryKind::RazerMouse, &mouse, 0x1F, 0x80), None);

        // 非 0x80 字段直接读取百分比并校验 <= 100
        mouse[8] = 0x21;
        mouse[10] = 73;
        mouse[89] = xor(&mouse[3..89]);
        assert_eq!(
            parse(HidBatteryKind::RazerMouse, &mouse, 0x1F, 0x21),
            Some(HidBatteryValue {
                percent: 73,
                charging: None,
            })
        );
        mouse[10] = 101;
        mouse[89] = xor(&mouse[3..89]);
        assert_eq!(parse(HidBatteryKind::RazerMouse, &mouse, 0x1F, 0x21), None);

        let mut headset = [0u8; 64];
        headset[0] = 2;
        headset[2] = 0x50;
        headset[3] = 0x49;
        headset[12] = 0x21;
        headset[13] = 1;
        headset[14] = 1;
        headset[15] = 48;
        assert_eq!(
            parse(HidBatteryKind::RazerHeadset, &headset, 1, 0x21),
            Some(HidBatteryValue {
                percent: 48,
                charging: None,
            })
        );
        headset[15] = 101;
        assert_eq!(parse(HidBatteryKind::RazerHeadset, &headset, 1, 0x21), None);
    }

    #[test]
    fn parse_atk_mouse_and_headset() {
        let mut mouse = [0u8; 17];
        mouse[0] = 8;
        mouse[1] = 4;
        mouse[6] = 90;
        mouse[7] = 1;
        mouse[16] = 0x4Du8.wrapping_sub(sum(&mouse[1..16]));
        assert_eq!(
            parse(HidBatteryKind::AtkMouse, &mouse, 1, 0x21),
            Some(HidBatteryValue {
                percent: 90,
                charging: Some(true),
            })
        );

        mouse[7] = 0;
        mouse[16] = 0x4Du8.wrapping_sub(sum(&mouse[1..16]));
        assert_eq!(
            parse(HidBatteryKind::AtkMouse, &mouse, 1, 0x21),
            Some(HidBatteryValue {
                percent: 90,
                charging: Some(false),
            })
        );

        mouse[7] = 2;
        mouse[16] = 0x4Du8.wrapping_sub(sum(&mouse[1..16]));
        assert_eq!(
            parse(HidBatteryKind::AtkMouse, &mouse, 1, 0x21),
            Some(HidBatteryValue {
                percent: 90,
                charging: None,
            })
        );

        // 坏校验和
        mouse[16] = mouse[16].wrapping_add(1);
        assert_eq!(parse(HidBatteryKind::AtkMouse, &mouse, 1, 0x21), None);

        // 电量越界
        mouse[6] = 101;
        mouse[16] = 0x4Du8.wrapping_sub(sum(&mouse[1..16]));
        assert_eq!(parse(HidBatteryKind::AtkMouse, &mouse, 1, 0x21), None);

        let mut headset = [0u8; 64];
        headset[0] = 0x55;
        headset[1] = 0x65;
        headset[2] = 55;
        headset[3] = 3;
        assert_eq!(
            parse(HidBatteryKind::AtkHeadset, &headset, 1, 0x21),
            Some(HidBatteryValue {
                percent: 55,
                charging: Some(true),
            })
        );
        headset[3] = 2;
        assert_eq!(
            parse(HidBatteryKind::AtkHeadset, &headset, 1, 0x21),
            Some(HidBatteryValue {
                percent: 55,
                charging: Some(false),
            })
        );
        headset[3] = 0x1A;
        assert_eq!(
            parse(HidBatteryKind::AtkHeadset, &headset, 1, 0x21),
            Some(HidBatteryValue {
                percent: 55,
                charging: None,
            })
        );
        headset[2] = 101;
        assert_eq!(parse(HidBatteryKind::AtkHeadset, &headset, 1, 0x21), None);
    }

    #[test]
    fn parse_inphic9_and_inphic10() {
        let mut frame9 = [0u8; 33];
        frame9[0] = 0x0C;
        frame9[1] = 1;
        frame9[2] = 0x20;
        frame9[4] = 7;
        frame9[6] = 1;
        frame9[0x12] = 77;
        frame9[0x13] = 2;
        frame9[0x15] = 1;
        assert_eq!(
            parse(HidBatteryKind::Inphic9, &frame9, 7, 0x21),
            Some(HidBatteryValue {
                percent: 77,
                charging: Some(true),
            })
        );

        frame9[0x13] = 1;
        assert_eq!(
            parse(HidBatteryKind::Inphic9, &frame9, 7, 0x21),
            Some(HidBatteryValue {
                percent: 77,
                charging: Some(false),
            })
        );

        frame9[0x12] = 101;
        assert_eq!(parse(HidBatteryKind::Inphic9, &frame9, 7, 0x21), None);

        let frame10 = [3, 0x95, 0x40, 2, 88];
        assert_eq!(
            parse(HidBatteryKind::Inphic10, &frame10, 2, 0x21),
            Some(HidBatteryValue {
                percent: 88,
                charging: None,
            })
        );
        assert_eq!(
            parse(HidBatteryKind::Inphic10, &[3, 0x95, 0x40, 2, 101], 2, 0x21),
            None
        );
        assert_eq!(
            parse(HidBatteryKind::Inphic10, &[3, 0x77, 0x40, 2, 88], 2, 0x21),
            None
        );
    }

    #[test]
    fn parse_logitech_supports_unified_legacy_charging_and_range() {
        let mut frame = [0u8; 20];
        frame[0] = 0x11;
        frame[1] = 2;
        frame[2] = 0x07;
        frame[3] = 0x1E;
        frame[4] = 62;
        frame[6] = 1;

        assert_eq!(parse(HidBatteryKind::Logitech, &frame, 1, 0x21), None);
        assert!(matches_logitech(&frame, 2, 0x07, 0x1E));
        assert_eq!(
            parse_logitech(&frame, 2, 0x07, true),
            Some(HidBatteryValue {
                percent: 62,
                charging: Some(true),
            })
        );

        frame[3] = 0x0E;
        frame[6] = 3;
        assert_eq!(
            parse_logitech(&frame, 2, 0x07, false),
            Some(HidBatteryValue {
                percent: 62,
                charging: Some(false),
            })
        );

        frame[6] = 9;
        assert_eq!(
            parse_logitech(&frame, 2, 0x07, false),
            Some(HidBatteryValue {
                percent: 62,
                charging: None,
            })
        );

        frame[4] = 101;
        assert_eq!(parse_logitech(&frame, 2, 0x07, false), None);
    }
}
