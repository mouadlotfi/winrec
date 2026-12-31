use std::path::Path;
use windows::core::{GUID, PCWSTR};
use windows::Win32::Media::MediaFoundation::*;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn set_size(mt: &IMFMediaType, w: u32, h: u32) -> Result<()> {
    unsafe { mt.SetUINT64(&MF_MT_FRAME_SIZE, ((w as u64) << 32) | h as u64)? };
    Ok(())
}

fn set_ratio(mt: &IMFMediaType, key: &GUID, n: u32, d: u32) -> Result<()> {
    unsafe { mt.SetUINT64(key, ((n as u64) << 32) | d as u64)? };
    Ok(())
}

// COM interfaces are not auto-Send in windows-rs. Encoder is created and used
// in the multithreaded apartment, moved once to the writer thread, and never shared.
unsafe impl Send for Encoder {}

pub struct Encoder {
    writer: IMFSinkWriter,
    video_stream: u32,
    audio_stream: Option<u32>,
    audio_rate: u32,
    audio_frames: u64,
}

impl Encoder {
    pub fn new(
        path: &Path,
        width: u32,
        height: u32,
        fps: u32,
        bitrate: u32,
        audio_rate: Option<u32>,
    ) -> Result<Self> {
        unsafe {
            let mut attrs: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut attrs, 4)?;
            let attrs = attrs.ok_or("MFCreateAttributes returned null")?;
            // Hardware MFTs are an optimization; SinkWriter falls back to software.
            let _ = attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1);
            let _ = attrs.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1);

            let wide: Vec<u16> = path
                .as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            let writer: IMFSinkWriter = MFCreateSinkWriterFromURL(
                PCWSTR(wide.as_ptr()),
                None::<&IMFByteStream>,
                Some(&attrs),
            )?;

            // H.264 video output.
            let out = MFCreateMediaType()?;
            out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            out.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, bitrate)?;
            out.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            set_size(&out, width, height)?;
            set_ratio(&out, &MF_MT_FRAME_RATE, fps, 1)?;
            set_ratio(&out, &MF_MT_PIXEL_ASPECT_RATIO, 1, 1)?;
            let video_stream = writer.AddStream(&out)?;

            // NV12 input avoids relying on the Video Processor MFT and is what
            // hardware H.264 encoders expect; conversion is done in nv12.rs.
            let input = MFCreateMediaType()?;
            input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            input.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            set_size(&input, width, height)?;
            set_ratio(&input, &MF_MT_FRAME_RATE, fps, 1)?;
            set_ratio(&input, &MF_MT_PIXEL_ASPECT_RATIO, 1, 1)?;
            writer.SetInputMediaType(video_stream, &input, None::<&IMFAttributes>)?;

            // Optional AAC audio output.
            let mut audio_stream = None;
            if let Some(rate) = audio_rate {
                let aout = MFCreateMediaType()?;
                aout.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                aout.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
                aout.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
                aout.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, rate)?;
                aout.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
                aout.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 16000)?;
                aout.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)?;
                aout.SetUINT32(&MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION, 0x29)?;
                let stream = writer.AddStream(&aout)?;

                let ain = MFCreateMediaType()?;
                ain.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                ain.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
                ain.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
                ain.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, rate)?;
                ain.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
                ain.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)?;
                ain.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, rate * 4)?;
                ain.SetUINT32(&MF_MT_ALL_SAMPLES_INDEPENDENT, 1)?;
                writer.SetInputMediaType(stream, &ain, None::<&IMFAttributes>)?;
                audio_stream = Some(stream);
            }

            writer.BeginWriting()?;

            Ok(Self {
                writer,
                video_stream,
                audio_stream,
                audio_rate: audio_rate.unwrap_or(0),
                audio_frames: 0,
            })
        }
    }

    pub fn write_video(&self, data: &[u8], pts: i64, duration: i64) -> Result<()> {
        write_sample(&self.writer, self.video_stream, data, pts, duration)
    }

    pub fn write_audio(&mut self, data: &[u8], frames: u32) -> Result<()> {
        let stream = match self.audio_stream {
            Some(s) => s,
            None => return Ok(()),
        };
        let rate = self.audio_rate as i64;
        let pts = (self.audio_frames as i64) * 10_000_000 / rate;
        let next = ((self.audio_frames + frames as u64) as i64) * 10_000_000 / rate;
        self.audio_frames += frames as u64;
        write_sample(&self.writer, stream, data, pts, next - pts)
    }

    pub fn finalize(self) -> Result<()> {
        unsafe { self.writer.Finalize()? };
        Ok(())
    }
}

fn write_sample(writer: &IMFSinkWriter, stream: u32, data: &[u8], pts: i64, dur: i64) -> Result<()> {
    if data.is_empty() {
        return Ok(());
    }
    unsafe {
        let buffer = MFCreateMemoryBuffer(data.len() as u32)?;
        let mut ptr: *mut u8 = std::ptr::null_mut();
        buffer.Lock(&mut ptr, None, None)?;
        std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
        buffer.Unlock()?;
        buffer.SetCurrentLength(data.len() as u32)?;

        let sample = MFCreateSample()?;
        sample.AddBuffer(&buffer)?;
        sample.SetSampleTime(pts)?;
        sample.SetSampleDuration(dur.max(1))?;
        writer.WriteSample(stream, &sample)?;
    }
    Ok(())
}

trait OsStrEncodeWide {
    fn encode_wide(&self) -> std::os::windows::ffi::EncodeWide<'_>;
}

impl OsStrEncodeWide for std::ffi::OsStr {
    fn encode_wide(&self) -> std::os::windows::ffi::EncodeWide<'_> {
        std::os::windows::ffi::OsStrExt::encode_wide(self)
    }
}
