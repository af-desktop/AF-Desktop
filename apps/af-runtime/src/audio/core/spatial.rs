//! 读取指定输出的空间音效，按显式请求交给 Windows 设置。

use af_audio::device::Direction;
use windows::Media::Audio::{SpatialAudioDeviceConfiguration, SpatialAudioFormatSubtype};
use windows::Win32::Foundation::{E_FAIL, ERROR_CANCELLED, ERROR_NOT_FOUND};
use windows::Win32::Media::Audio::eRender;
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE};
use windows::Win32::UI::Shell::{
    SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{Error, HRESULT, HSTRING, Result, w};

use af_contract::audio::SpatialState;

use super::{Apartment, defaults, device_interface_id, endpoint_id, enumerator};
use crate::winrt;

pub(in crate::audio) fn spatial(id: &str) -> Result<SpatialState> {
    let apartment = Apartment::enter()?;
    let _winrt = winrt::Apartment::start()?;
    let enumerator = enumerator(&apartment)?;
    // SAFETY: 枚举器属于当前 MTA，端点 ID 已由管道检查。
    let device = unsafe { enumerator.GetDevice(&HSTRING::from(id))? };
    if !defaults::active(&device, eRender) {
        return Err(HRESULT::from_win32(ERROR_NOT_FOUND.0).into());
    }
    let id = device_interface_id(&endpoint_id(&device)?, Direction::Output);
    let configuration = SpatialAudioDeviceConfiguration::GetForDeviceId(&HSTRING::from(id))?;
    if !configuration.IsSpatialAudioSupported()? {
        return Ok(SpatialState::Unsupported);
    }
    let format_id = String::from_utf16(&configuration.ActiveSpatialAudioFormat()?)
        .map_err(|_| Error::from(E_FAIL))?;
    Ok(classify(format_id, known_name))
}

fn normalized_id(id: &str) -> &str {
    let id = id.trim();
    id.strip_prefix('{')
        .and_then(|value| value.strip_suffix('}'))
        .unwrap_or(id)
}

fn classify(format_id: String, name: impl FnOnce(&str) -> Option<String>) -> SpatialState {
    let id = normalized_id(&format_id);
    if id.is_empty() || id == "00000000-0000-0000-0000-000000000000" {
        SpatialState::Off
    } else {
        let name = name(id);
        SpatialState::Active { format_id, name }
    }
}

fn known_name(id: &str) -> Option<String> {
    use SpatialAudioFormatSubtype as Subtype;

    let formats = [
        (Subtype::WindowsSonic as fn() -> _, "Windows Sonic"),
        (
            Subtype::DolbyAtmosForHeadphones,
            "Dolby Atmos for Headphones",
        ),
        (
            Subtype::DolbyAtmosForHomeTheater,
            "Dolby Atmos for Home Theater",
        ),
        (Subtype::DolbyAtmosForSpeakers, "Dolby Atmos for Speakers"),
        (Subtype::DTSHeadphoneX, "DTS Headphone:X"),
        (Subtype::DTSXUltra, "DTS:X Ultra"),
    ];
    formats.into_iter().find_map(|(get, name)| {
        let format = String::from_utf16(&get().ok()?).ok()?;
        normalized_id(&format)
            .eq_ignore_ascii_case(id)
            .then(|| name.to_owned())
    })
}

pub(in crate::audio) fn open_sound_settings(current: impl Fn() -> bool) -> Result<()> {
    let _apartment = Apartment::enter_mode(COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE)?;
    if !current() {
        return Err(HRESULT::from_win32(ERROR_CANCELLED.0).into());
    }
    let mut request = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        // 此 STA 工作线程没有消息循环，Shell 必须在返回前完成调度。
        fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpVerb: w!("open"),
        lpFile: w!("ms-settings:sound-devices"),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: 请求使用静态 URI，当前线程已初始化 STA，结构存活到 Shell 返回。
    unsafe { ShellExecuteExW(&mut request) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_zero_formats_are_off() {
        for format in ["", "  ", "{00000000-0000-0000-0000-000000000000}"] {
            assert_eq!(
                classify(format.into(), |_| panic!("No active format")),
                SpatialState::Off
            );
        }
    }

    #[test]
    fn active_formats_preserve_original_id_and_optional_name() {
        let format = "{36FA7E51-0000-0000-0000-000000000001}";
        assert_eq!(
            classify(format.into(), |id| {
                assert_eq!(id, &format[1..format.len() - 1]);
                Some("Known".into())
            }),
            SpatialState::Active {
                format_id: format.into(),
                name: Some("Known".into()),
            }
        );
        assert_eq!(
            classify(format.into(), |_| None),
            SpatialState::Active {
                format_id: format.into(),
                name: None,
            }
        );
    }
}
