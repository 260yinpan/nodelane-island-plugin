use std::{
    f32::consts::TAU,
    ptr, slice,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{E_CHANGED_STATE, E_UNEXPECTED},
        Media::Audio::{
            AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY, AUDCLNT_BUFFERFLAGS_SILENT,
            AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
            AUDCLNT_STREAMFLAGS_LOOPBACK,
            Endpoints::{IAudioEndpointVolume, IAudioMeterInformation},
            IAudioCaptureClient, IAudioClient, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
            WAVE_FORMAT_PCM, WAVEFORMATEX, eMultimedia, eRender,
        },
        System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree},
    },
    core::{Error, Result},
};

pub(crate) struct Output {
    id: String,
    device: IMMDevice,
    volume: IAudioEndpointVolume,
    meter: Option<IAudioMeterInformation>,
    spectrum: Option<Result<Spectrum>>,
    checked: Instant,
}

pub(crate) struct Sample {
    pub id: String,
    pub volume: f32,
    pub peak: f32,
    pub bands: Option<[f32; 7]>,
}

impl Output {
    fn bands(&mut self) -> Option<[f32; 7]> {
        // 回环失败后仅在重新开始采样或更换设备时重试，避免每帧重开设备。
        let stream = self
            .spectrum
            .get_or_insert_with(|| Spectrum::open(&self.device));
        match stream.as_mut().ok()?.read() {
            Ok(levels) => Some(levels),
            Err(e) => {
                *stream = Err(e);
                None
            }
        }
    }
}

pub(crate) fn sample(
    cache: &mut Option<Output>,
    change: Option<(&str, f32)>,
    analyze: Option<bool>,
) -> Result<Sample> {
    // 播放时复用电平表，每秒核对一次默认设备；提交音量前必须立即核对，防止误调刚接入的耳机。
    if change.is_some()
        || cache
            .as_ref()
            .is_none_or(|o| o.checked.elapsed() >= Duration::from_secs(1))
    {
        // SAFETY: 模块在本线程持有 COM 公寓。GetId 返回的字符串由调用方释放。
        unsafe {
            let devices: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let device = devices.GetDefaultAudioEndpoint(eRender, eMultimedia)?;
            let raw = device.GetId()?;
            let id = raw.to_string();
            CoTaskMemFree(Some(raw.0.cast()));
            let id = id.map_err(|_| E_UNEXPECTED)?;
            if let Some(old) = cache
                && old.id == id
            {
                old.checked = Instant::now();
            } else {
                *cache = Some(Output {
                    id,
                    volume: device.Activate(CLSCTX_ALL, None)?,
                    meter: device.Activate(CLSCTX_ALL, None).ok(),
                    device,
                    spectrum: None,
                    checked: Instant::now(),
                });
            }
        }
    }
    let output = cache.as_mut().ok_or(E_UNEXPECTED)?;
    // SAFETY: 两个接口均属于这个输出端点；不注册回调，事件上下文可为空。
    unsafe {
        if let Some((id, level)) = change {
            if output.id != id {
                return Err(Error::new(E_CHANGED_STATE, "audio output changed"));
            }
            output
                .volume
                .SetMasterVolumeLevelScalar(level, ptr::null())?;
            if level > 0. && output.volume.GetMute()?.as_bool() {
                output.volume.SetMute(false, ptr::null())?;
            }
        }
        // 静音显示零，提交后以驱动实际接受的档位为准。电平表不可用不影响调音量。
        let volume = if output.volume.GetMute()?.as_bool() {
            0.
        } else {
            output.volume.GetMasterVolumeLevelScalar()?
        };
        if !(0.0..=1.0).contains(&volume) {
            return Err(E_UNEXPECTED.into());
        }
        let peak = output
            .meter
            .as_ref()
            .filter(|_| volume > 0.)
            .and_then(|m| m.GetPeakValue().ok())
            .filter(|v| (0.0..=1.0).contains(v))
            .unwrap_or(0.);
        // 普通音量查询不消耗采样窗口。
        let bands = if volume == 0. || analyze == Some(false) {
            output.spectrum = None;
            None
        } else if analyze == Some(true) {
            output.bands()
        } else {
            None
        };
        Ok(Sample {
            id: output.id.clone(),
            volume,
            peak,
            bands,
        })
    }
}

const RATE: u32 = 24_000;
const CENTERS: [f32; 7] = [65., 150., 340., 760., 1700., 3800., 8000.];

struct Band {
    gain: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
    energy: f32,
}

impl Band {
    fn new(hz: f32) -> Self {
        // 等峰值二阶带通，Q=1.4。相邻频段略有交叠，扫频时能连续移到下一柱。
        let (sin, cos) = (TAU * hz / RATE as f32).sin_cos();
        let alpha = sin / 2.8;
        Self {
            gain: alpha / (1. + alpha),
            a1: 2. * cos / (1. + alpha),
            a2: (alpha - 1.) / (1. + alpha),
            z1: 0.,
            z2: 0.,
            energy: 0.,
        }
    }

    fn push(&mut self, x: f32) {
        let input = self.gain * x;
        let y = input + self.z1;
        self.z1 = self.a1 * y + self.z2;
        self.z2 = self.a2 * y - input;
        self.energy += y * y;
    }
}

struct Spectrum {
    capture: IAudioCaptureClient,
    client: IAudioClient,
    filters: [Band; 7],
    reference: f32,
}

impl Spectrum {
    fn open(device: &IMMDevice) -> Result<Self> {
        // 只回环默认播放端点。由共享引擎混成单声道，200 ms 缓冲覆盖采样间隔和调度抖动。
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 1,
            nSamplesPerSec: RATE,
            nAvgBytesPerSec: RATE * 2,
            nBlockAlign: 2,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        // SAFETY: COM 接口都在插件线程创建、取样、释放，format 在同步初始化期间有效。
        unsafe {
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
                2_000_000,
                0,
                &format,
                None,
            )?;
            let capture = client.GetService()?;
            client.Start()?;
            Ok(Self {
                capture,
                client,
                filters: CENTERS.map(Band::new),
                reference: 0.,
            })
        }
    }

    fn read(&mut self) -> Result<[f32; 7]> {
        let mut count = 0;
        // 只处理已到达的包，限制单次回调工作量；回环数据就地分析后立即归还。
        for _ in 0..64 {
            let (mut data, mut frames, mut flags) = (ptr::null_mut(), 0, 0);
            // SAFETY: GetBuffer 与 ReleaseBuffer 在同一线程配对。每帧是 2 字节 PCM，
            // 静音包可能没有数据指针，切片不会跨过 ReleaseBuffer。
            unsafe {
                self.capture
                    .GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                if frames == 0 {
                    break;
                }
                // 跳过的静音区间及丢包会中断波形，不能把上一段的滤波余振带进新数据。
                let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
                if silent || flags & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32 != 0 {
                    for filter in &mut self.filters {
                        filter.z1 = 0.;
                        filter.z2 = 0.;
                    }
                }
                if !silent && !data.is_null() {
                    let bytes = slice::from_raw_parts(data, frames as usize * 2);
                    for pair in bytes.as_chunks::<2>().0 {
                        let x = i16::from_le_bytes(*pair) as f32 / 32768.;
                        for filter in &mut self.filters {
                            filter.push(x);
                        }
                    }
                }
                count += frames;
                self.capture.ReleaseBuffer(frames)?;
            }
        }
        // 七段共用缓慢回落的响度参照，保留强弱差；补偿高频自然衰减，避免弱音全挤在底部。
        let rms = std::array::from_fn(|i| {
            let energy = std::mem::take(&mut self.filters[i].energy);
            (energy / count.max(1) as f32).sqrt() * [1., 1., 1.2, 1.5, 1.9, 2.4, 3.][i]
        });
        self.reference = rms
            .into_iter()
            .fold((self.reference * 0.95).max(0.02), f32::max);
        Ok(rms.map(|level| (level / self.reference).powf(0.7)))
    }
}

impl Drop for Spectrum {
    fn drop(&mut self) {
        // SAFETY: Stop 后先释放取样接口，再释放其所属的客户端。
        let _ = unsafe { self.client.Stop() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn low_mid_and_high_tones_light_separate_bars() {
        for (i, hz) in CENTERS.into_iter().enumerate() {
            let mut bands = CENTERS.map(Band::new);
            for frame in 0..RATE / 16 {
                let x = (TAU * hz * frame as f32 / RATE as f32).sin();
                for band in &mut bands {
                    band.push(x);
                }
            }
            for (j, band) in bands.iter().enumerate() {
                if i != j {
                    assert!(
                        bands[i].energy > 4. * band.energy,
                        "{hz} Hz vs {}",
                        CENTERS[j]
                    );
                }
            }
        }
    }
}
