// Audio endpoint enumeration for the setup bar (WASAPI / MMDevice API).

use windows::core::{IUnknown, PWSTR};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PropVariantToStringAlloc, PROPVARIANT};
use windows::Win32::System::Com::*;

use crate::log_line;

#[derive(Clone, Debug, Default)]
pub struct DeviceEntry {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Default)]
pub struct DeviceLists {
    pub system: Vec<DeviceEntry>,
    pub default_system: Option<String>,
    pub mic: Vec<DeviceEntry>,
    pub default_mic: Option<String>,
    pub cameras: Vec<DeviceEntry>,
    pub default_camera: Option<String>,
}

pub fn enumerate() -> DeviceLists {
    let mut lists = DeviceLists::default();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let enumerator: IMMDeviceEnumerator =
            match CoCreateInstance(&MMDeviceEnumerator, None::<&IUnknown>, CLSCTX_ALL) {
                Ok(e) => e,
                Err(e) => {
                    log_line(format!("devices: MMDeviceEnumerator failed: {e}"));
                    return lists;
                }
            };
        if let Ok(dev) = enumerator.GetDefaultAudioEndpoint(eRender, eConsole) {
            lists.default_system = device_name(&dev);
        }
        if let Ok(dev) = enumerator.GetDefaultAudioEndpoint(eCapture, eConsole) {
            lists.default_mic = device_name(&dev);
        }
        lists.system = collect(&enumerator, eRender);
        lists.mic = collect(&enumerator, eCapture);
        // Camera enumeration uses Media Foundation on its own MTA thread, independent of the UI's COM apartment.
        lists.cameras = std::thread::spawn(crate::camera::enumerate)
            .join()
            .unwrap_or_default()
            .into_iter()
            .map(|(id, name)| DeviceEntry { id, name })
            .collect();
        lists.default_camera = lists.cameras.first().map(|d| d.name.clone());
    }
    lists
}

unsafe fn device_id(dev: &IMMDevice) -> Option<String> {
    let pw = dev.GetId().ok()?;
    let s = pw.to_string().ok();
    CoTaskMemFree(Some(pw.0 as *const core::ffi::c_void));
    s
}

unsafe fn device_name(dev: &IMMDevice) -> Option<String> {
    let store = dev.OpenPropertyStore(STGM_READ).ok()?;
    let key: PROPERTYKEY = PKEY_Device_FriendlyName;
    let mut pv = match store.GetValue(&key) {
        Ok(v) => v,
        Err(_) => return None,
    };
    let name = match PropVariantToStringAlloc(&pv) {
        Ok(pw) => {
            let s = pw.to_string().ok();
            CoTaskMemFree(Some(pw.0 as *const core::ffi::c_void));
            s
        }
        Err(_) => None,
    };
    let _ = PropVariantClear(&mut pv);
    name
}

unsafe fn collect(enumerator: &IMMDeviceEnumerator, flow: EDataFlow) -> Vec<DeviceEntry> {
    let mut out = Vec::new();
    let Ok(coll) = enumerator.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) else {
        return out;
    };
    let count = coll.GetCount().unwrap_or(0);
    for i in 0..count {
        let Ok(dev) = coll.Item(i) else { continue };
        let Some(id) = device_id(&dev) else { continue };
        let name = device_name(&dev).unwrap_or_else(|| id.clone());
        out.push(DeviceEntry { id, name });
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

#[allow(dead_code)]
fn _pwstr(_: PWSTR) {}
