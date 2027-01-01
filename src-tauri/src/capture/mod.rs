// 録音キャプチャの基盤（ADR-0038）。
// - level: レベル計測と無音判定（純粋）
// - timeline: 壁時計基準のセグメント列・ギャップ/ドリフト処理・16k 描画（純粋）
// - reconnect: 再接続の状態機械（純粋）
// - device: 実デバイスを隠すトレイトと共通キャプチャループ（偽デバイスでテスト）
// - monitor: 100ms ごとのライブ監視
// - cpal_input / loopback: 実デバイス実装（マイク=cpal / システム音=Windows wasapi）

pub mod cpal_input;
pub mod device;
pub mod level;
pub mod loopback;
pub mod monitor;
pub mod reconnect;
pub mod timeline;
