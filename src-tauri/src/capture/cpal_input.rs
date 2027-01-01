// マイク入力（cpal）の CaptureStream 実装（ADR-0038 決定4）。
// cpal はコールバック駆動なので、コールバックでチャンクを f32 へ正規化してチャネルへ送り、
// キャプチャループ側が read() で受け取る（チャンク単位の小さなコピーのみ・全体コピーは無い）。
// エラーコールバックのうちデバイス喪失・既定変更（cpal 0.18 は既定から作ったストリームで既定が
// 変わると StreamInvalidated を通知）を故障として返し、ループが開き直す。

use std::sync::mpsc;
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use super::device::{CaptureStream, StreamFault, StreamOpener};

enum Msg {
    Data(Vec<f32>),
    Fault(String),
}

/// cpal のエラー種別のうち、開き直しが要るもの。
fn is_fatal(kind: cpal::ErrorKind) -> bool {
    matches!(
        kind,
        cpal::ErrorKind::DeviceNotAvailable
            | cpal::ErrorKind::StreamInvalidated
            | cpal::ErrorKind::DeviceChanged
            | cpal::ErrorKind::HostUnavailable
    )
}

pub struct CpalInputStream {
    _stream: cpal::Stream,
    rx: mpsc::Receiver<Msg>,
    sample_rate: u32,
    channels: u16,
    name: String,
}

impl CaptureStream for CpalInputStream {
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
        match self
            .rx
            .recv_timeout(Duration::from_millis(timeout_ms as u64))
        {
            Ok(Msg::Data(v)) => {
                *buf = v;
                Ok(true)
            }
            Ok(Msg::Fault(e)) => Err(StreamFault::DeviceLost(e)),
            Err(mpsc::RecvTimeoutError::Timeout) => Ok(false),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(StreamFault::DeviceLost(
                "stream callback disconnected".into(),
            )),
        }
    }
}

/// マイクを開く。`device_name` 指定時はその入力デバイス（無ければ既定へフォールバック）。
pub struct CpalInputOpener {
    pub device_name: Option<String>,
}

impl StreamOpener for CpalInputOpener {
    fn open(&mut self) -> Result<Box<dyn CaptureStream>, String> {
        let host = cpal::default_host();
        let picked = self
            .device_name
            .as_ref()
            .filter(|n| !n.trim().is_empty())
            .and_then(|name| {
                host.input_devices()
                    .ok()
                    .and_then(|mut it| it.find(|d| &d.to_string() == name))
            })
            .or_else(|| host.default_input_device());
        let device = picked.ok_or_else(|| crate::errcode::E_NO_INPUT_DEVICE.to_string())?;
        let name = device.to_string();
        let config = device
            .default_input_config()
            .map_err(|e| crate::errcode::ec(crate::errcode::E_INPUT_CONFIG, e))?;
        let sample_rate = config.sample_rate();
        let channels = config.channels();
        let sample_format = config.sample_format();
        let stream_config: cpal::StreamConfig = config.into();

        let (tx, rx) = mpsc::channel::<Msg>();
        let tx_err = tx.clone();
        let err_fn = move |e: cpal::Error| {
            if is_fatal(e.kind()) {
                let _ = tx_err.send(Msg::Fault(e.to_string()));
            } else {
                eprintln!("録音ストリームエラー: {e}");
            }
        };

        // 入力フォーマット別に [-1.0, 1.0] の f32 へ正規化して送る。
        let stream = match sample_format {
            cpal::SampleFormat::F32 => device.build_input_stream(
                stream_config,
                move |data: &[f32], _: &_| {
                    let _ = tx.send(Msg::Data(data.to_vec()));
                },
                err_fn,
                None,
            ),
            cpal::SampleFormat::I16 => device.build_input_stream(
                stream_config,
                move |data: &[i16], _: &_| {
                    let _ = tx.send(Msg::Data(
                        data.iter().map(|&s| s as f32 / i16::MAX as f32).collect(),
                    ));
                },
                err_fn,
                None,
            ),
            cpal::SampleFormat::U16 => device.build_input_stream(
                stream_config,
                move |data: &[u16], _: &_| {
                    let _ = tx.send(Msg::Data(
                        data.iter()
                            .map(|&s| (s as f32 / u16::MAX as f32) * 2.0 - 1.0)
                            .collect(),
                    ));
                },
                err_fn,
                None,
            ),
            fmt => {
                return Err(crate::errcode::ec(
                    crate::errcode::E_UNSUPPORTED_FORMAT,
                    format!("{fmt:?}"),
                ))
            }
        }
        .map_err(|e| crate::errcode::ec(crate::errcode::E_STREAM_BUILD, e))?;
        stream
            .play()
            .map_err(|e| crate::errcode::ec(crate::errcode::E_REC_START, e))?;
        Ok(Box::new(CpalInputStream {
            _stream: stream,
            rx,
            sample_rate,
            channels,
            name,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_loss_and_default_change_are_fatal() {
        assert!(is_fatal(cpal::ErrorKind::DeviceNotAvailable));
        assert!(is_fatal(cpal::ErrorKind::StreamInvalidated));
        assert!(is_fatal(cpal::ErrorKind::DeviceChanged));
        assert!(
            !is_fatal(cpal::ErrorKind::RealtimeDenied),
            "品質低下だけなら録音を続ける"
        );
    }
}
