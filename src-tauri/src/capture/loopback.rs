// システム音（Windows WASAPI ループバック）の CaptureStream 実装（S1.3 / ADR-0013・ADR-0038 決定4）。
// レンダーデバイス + Direction::Capture で wasapi が AUDCLNT_STREAMFLAGS_LOOPBACK を設定する（wasapi 0.28）。
// 故障検知（旧実装は continue で握りつぶし、出力切替後は何も取れなかった）:
// - GetBuffer / GetNextPacketSize のエラー（AUDCLNT_E_DEVICE_INVALIDATED 等）→ DeviceLost。
//   無音時はイベントが来ないので、タイムアウトのたびに GetNextPacketSize で生存を確かめる。
// - 出力を指定していない（既定に追従）場合、1 秒ごとに既定の出力デバイス ID を確かめ、変われば DefaultChanged。

use std::collections::VecDeque;

/// WASAPI キャプチャの生バイト列を f32 へ変換して `out` に追記し、使った分を queue から除く。
/// 共有モードのミックスフォーマットは通常 32bit float。16bit PCM もフォールバック対応。
/// 端数（1 サンプルに満たないバイト）は次回へ残す。純粋関数（全 OS でテストする）。
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn drain_pcm_as_f32(queue: &mut VecDeque<u8>, bits: u16, out: &mut Vec<f32>) {
    let bps = if bits == 16 { 2 } else { 4 };
    let n = queue.len() / bps * bps;
    if n == 0 {
        return;
    }
    let bytes = &queue.make_contiguous()[..n];
    if bps == 2 {
        out.extend(
            bytes
                .chunks_exact(2)
                .map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / i16::MAX as f32),
        );
    } else {
        out.extend(
            bytes
                .chunks_exact(4)
                .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])),
        );
    }
    queue.drain(..n);
}

#[cfg(windows)]
pub use win::{LoopbackOpener, LoopbackStream};

#[cfg(windows)]
mod win {
    use std::collections::VecDeque;
    use std::time::{Duration, Instant};

    use wasapi::{DeviceEnumerator, Direction, StreamMode};

    use super::super::device::{CaptureStream, StreamFault, StreamOpener};
    use super::drain_pcm_as_f32;
    use crate::errcode;

    /// 既定の出力デバイスの変更を確かめる間隔。
    const DEFAULT_CHECK: Duration = Duration::from_secs(1);

    pub struct LoopbackStream {
        enumerator: DeviceEnumerator,
        audio_client: wasapi::AudioClient,
        capture_client: wasapi::AudioCaptureClient,
        h_event: wasapi::Handle,
        sample_rate: u32,
        channels: u16,
        bits: u16,
        name: String,
        id: String,
        follow_default: bool,
        last_default_check: Instant,
        queue: VecDeque<u8>,
    }

    impl Drop for LoopbackStream {
        fn drop(&mut self) {
            let _ = self.audio_client.stop_stream();
        }
    }

    impl LoopbackStream {
        fn default_changed(&mut self) -> bool {
            if !self.follow_default || self.last_default_check.elapsed() < DEFAULT_CHECK {
                return false;
            }
            self.last_default_check = Instant::now();
            match self
                .enumerator
                .get_default_device(Direction::Render)
                .and_then(|d| d.get_id())
            {
                Ok(id) => id != self.id,
                // 既定が無い（全出力が外れた）: 今のデバイスの生存確認に任せる。
                Err(_) => false,
            }
        }
    }

    impl CaptureStream for LoopbackStream {
        fn sample_rate(&self) -> u32 {
            self.sample_rate
        }
        fn channels(&self) -> u16 {
            self.channels
        }
        fn device_name(&self) -> String {
            self.name.clone()
        }
        fn read(&mut self, buf: &mut Vec<f32>, timeout_ms: u32) -> Result<bool, StreamFault> {
            if self.default_changed() {
                return Err(StreamFault::DefaultChanged);
            }
            let lost = |e: wasapi::WasapiError| StreamFault::DeviceLost(e.to_string());
            if self.h_event.wait_for_event(timeout_ms).is_err() {
                // 無音時はイベントが来ない。デバイスが生きているかだけ確かめる。
                self.capture_client.get_next_packet_size().map_err(lost)?;
                return Ok(false);
            }
            // 1 回のイベントで複数パケットが溜まっていることがあるので、空になるまで読む。
            loop {
                match self.capture_client.get_next_packet_size().map_err(lost)? {
                    Some(0) => break,
                    _ => {
                        self.capture_client
                            .read_from_device_to_deque(&mut self.queue)
                            .map_err(lost)?;
                    }
                }
            }
            buf.clear();
            drain_pcm_as_f32(&mut self.queue, self.bits, buf);
            Ok(!buf.is_empty())
        }
    }

    /// 出力デバイスのループバックを開く。`device_id` が空/None なら OS 既定に追従する。
    /// 指定デバイスが無い（外された）ときは既定へフォールバックし、以後は既定に追従する。
    pub struct LoopbackOpener {
        pub device_id: Option<String>,
    }

    impl StreamOpener for LoopbackOpener {
        fn open(&mut self) -> Result<Box<dyn CaptureStream>, String> {
            wasapi::initialize_mta()
                .ok()
                .map_err(|e| errcode::ec(errcode::E_COM_INIT, e))?;
            let enumerator =
                DeviceEnumerator::new().map_err(|e| errcode::ec(errcode::E_AUDIO_ENUM, e))?;
            let wanted = self.device_id.as_deref().filter(|s| !s.trim().is_empty());
            let (device, follow_default) = match wanted.map(|id| enumerator.get_device(id)) {
                Some(Ok(d)) => (d, false),
                _ => (
                    enumerator
                        .get_default_device(Direction::Render)
                        .map_err(|e| errcode::ec(errcode::E_OUTPUT_DEVICE, e))?,
                    true,
                ),
            };
            let id = device.get_id().unwrap_or_default();
            let name = device
                .get_friendlyname()
                .unwrap_or_else(|_| "出力デバイス".into());
            let mut audio_client = device
                .get_iaudioclient()
                .map_err(|e| errcode::ec(errcode::E_AUDIO_CLIENT, e))?;
            let format = audio_client
                .get_mixformat()
                .map_err(|e| errcode::ec(errcode::E_MIX_FORMAT, e))?;
            let sample_rate = format.get_samplespersec();
            let channels = format.get_nchannels();
            let bits = format.get_bitspersample();
            let (def_time, _min_time) = audio_client
                .get_device_period()
                .map_err(|e| errcode::ec(errcode::E_DEVICE_PERIOD, e))?;
            // レンダーデバイスを Capture 方向で初期化 → ループバック。共有モード必須。
            let mode = StreamMode::EventsShared {
                autoconvert: true,
                buffer_duration_hns: def_time,
            };
            audio_client
                .initialize_client(&format, Direction::Capture, mode, None)
                .map_err(|e| errcode::ec(errcode::E_LOOPBACK_INIT, e))?;
            let h_event = audio_client
                .set_get_eventhandle()
                .map_err(|e| errcode::ec(errcode::E_EVENT_HANDLE, e))?;
            let capture_client = audio_client
                .get_audiocaptureclient()
                .map_err(|e| errcode::ec(errcode::E_CAPTURE_CLIENT, e))?;
            audio_client
                .start_stream()
                .map_err(|e| errcode::ec(errcode::E_LOOPBACK_START, e))?;
            Ok(Box::new(LoopbackStream {
                enumerator,
                audio_client,
                capture_client,
                h_event,
                sample_rate,
                channels,
                bits,
                name,
                id,
                follow_default,
                last_default_check: Instant::now(),
                queue: VecDeque::new(),
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_f32_le_and_keeps_partial_bytes() {
        let mut q: VecDeque<u8> = VecDeque::new();
        q.extend(0.5f32.to_le_bytes());
        q.extend((-0.25f32).to_le_bytes());
        q.extend([0x00, 0x01]); // 端数
        let mut out = Vec::new();
        drain_pcm_as_f32(&mut q, 32, &mut out);
        assert_eq!(out, vec![0.5, -0.25]);
        assert_eq!(q.len(), 2, "端数は次回へ残す");
    }

    #[test]
    fn converts_i16_le() {
        let mut q: VecDeque<u8> = VecDeque::new();
        q.extend(i16::MAX.to_le_bytes());
        q.extend(0i16.to_le_bytes());
        let mut out = Vec::new();
        drain_pcm_as_f32(&mut q, 16, &mut out);
        assert_eq!(out, vec![1.0, 0.0]);
        assert!(q.is_empty());
    }

    #[test]
    fn handles_wrapped_deque() {
        // VecDeque がリングの折り返しをまたいでいても正しく変換する。
        let mut q: VecDeque<u8> = VecDeque::with_capacity(8);
        q.extend([0u8; 6]);
        q.drain(..6);
        q.extend(1.0f32.to_le_bytes());
        q.extend(2.0f32.to_le_bytes());
        let mut out = Vec::new();
        drain_pcm_as_f32(&mut q, 32, &mut out);
        assert_eq!(out, vec![1.0, 2.0]);
    }
}
