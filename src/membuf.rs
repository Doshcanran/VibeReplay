// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Буфер повторов в оперативной памяти (вместо файлов-кусков на диске —
//! бережёт ресурс SSD).
//!
//! ffmpeg пишет MPEG-TS в stdout; поток режется на куски ровно по ключевым
//! кадрам видео (пакет видео с PUSI и флагом random access), поэтому каждый
//! кусок можно декодировать с начала — как файл-кусок на диске. Куски
//! хранятся с номером поколения процесса: при бесшовной смене два ffmpeg
//! пишут параллельно, а порядок (поколение, номер) остаётся хронологическим.

use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::sync::{Arc, Mutex};

const P: usize = 188;

#[derive(Default)]
struct State {
    /// Готовые куски: (поколение, номер) → данные.
    done: BTreeMap<(u32, u64), Arc<Vec<u8>>>,
    /// Недописанный кусок каждого работающего поколения.
    partial: HashMap<u32, Vec<u8>>,
    bytes: u64,
}

#[derive(Default)]
pub struct MemBuf {
    st: Mutex<State>,
}

fn lock(m: &Mutex<State>) -> std::sync::MutexGuard<'_, State> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Кусок для сохранения.
pub enum Piece {
    File(std::fs::File),
    Mem(Arc<Vec<u8>>),
}

impl MemBuf {
    /// Читает stdout ffmpeg поколения `generation` в отдельном потоке.
    pub fn attach(self: &Arc<Self>, generation: u32, mut out: impl Read + Send + 'static) {
        let me = self.clone();
        std::thread::spawn(move || {
            let mut carry: Vec<u8> = Vec::with_capacity(1 << 17);
            let mut buf = vec![0u8; 1 << 16];
            let mut counts: HashMap<u16, u32> = HashMap::new();
            let mut video: Option<u16> = None;
            let mut seen = 0u32;
            let mut seq = 0u64;
            loop {
                let n = match out.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                carry.extend_from_slice(&buf[..n]);
                let mut st = lock(&me.st);
                let mut i = 0;
                while carry.len() - i >= P {
                    if carry[i] != 0x47 {
                        i += 1; // потеря синхронизации — ищем следующий пакет
                        continue;
                    }
                    let pkt = &carry[i..i + P];
                    let pid = ((pkt[1] as u16 & 0x1F) << 8) | pkt[2] as u16;
                    // Видео — самый частый PID (определяется по первым пакетам).
                    if video.is_none() {
                        *counts.entry(pid).or_default() += 1;
                        seen += 1;
                        if seen >= 400 {
                            video = counts.iter().max_by_key(|(_, c)| **c).map(|(p, _)| *p);
                        }
                    }
                    let pusi = pkt[1] & 0x40 != 0;
                    let has_af = (pkt[3] >> 4) & 0x2 != 0;
                    let rai = has_af && pkt[4] > 0 && pkt[5] & 0x40 != 0;
                    let part = st.partial.entry(generation).or_default();
                    if Some(pid) == video && pusi && rai && !part.is_empty() {
                        // Новый ключевой кадр — прежний кусок готов.
                        let chunk = std::mem::take(part);
                        st.done.insert((generation, seq), Arc::new(chunk));
                        seq += 1;
                    }
                    st.partial.entry(generation).or_default().extend_from_slice(pkt);
                    st.bytes += P as u64;
                    i += P;
                }
                drop(st);
                carry.drain(..i);
            }
            // Процесс завершился («q») — последний кусок дописан целиком.
            let mut st = lock(&me.st);
            if let Some(part) = st.partial.remove(&generation) {
                if !part.is_empty() {
                    st.done.insert((generation, seq), Arc::new(part));
                }
            }
        });
    }

    /// Появились ли данные от поколения (для бесшовной смены).
    pub fn has_data(&self, generation: u32) -> bool {
        let st = lock(&self.st);
        st.partial.get(&generation).is_some_and(|p| !p.is_empty()) || st.done.keys().any(|(g, _)| *g == generation)
    }

    /// Оставляет только последние `keep` готовых кусков.
    pub fn trim(&self, keep: usize) {
        let mut st = lock(&self.st);
        while st.done.len() > keep {
            let Some((&k, _)) = st.done.iter().next() else { break };
            if let Some(v) = st.done.remove(&k) {
                st.bytes = st.bytes.saturating_sub(v.len() as u64);
            }
        }
    }

    pub fn bytes(&self) -> u64 {
        lock(&self.st).bytes
    }

    /// Последние `n` кусков для сохранения (+ недописанный кусок текущего
    /// поколения — его последний кадр обрежет сохранение). Второе значение —
    /// ключ последнего готового куска: до него буфер можно очистить.
    pub fn take_last(&self, n: usize) -> (Vec<Piece>, Option<(u32, u64)>) {
        let st = lock(&self.st);
        let upto = st.done.keys().next_back().copied();
        let mut all: Vec<((u32, u64), Arc<Vec<u8>>)> = st.done.iter().map(|(k, v)| (*k, v.clone())).collect();
        for (g, p) in &st.partial {
            if !p.is_empty() {
                all.push(((*g, u64::MAX), Arc::new(p.clone())));
            }
        }
        all.sort_by_key(|(k, _)| *k);
        let start = all.len().saturating_sub(n);
        (all.drain(start..).map(|(_, v)| Piece::Mem(v)).collect(), upto)
    }

    /// Удаляет готовые куски до `upto` включительно (они уже сохранены).
    pub fn drop_through(&self, upto: (u32, u64)) {
        let mut st = lock(&self.st);
        let keep = st.done.split_off(&(upto.0, upto.1 + 1));
        let gone = std::mem::replace(&mut st.done, keep);
        let bytes: u64 = gone.values().map(|v| v.len() as u64).sum();
        st.bytes = st.bytes.saturating_sub(bytes);
    }
}

/// Свободная физическая память (байты).
pub fn available_ram() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    (unsafe { GlobalMemoryStatusEx(&mut m) } != 0).then_some(m.ullAvailPhys)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Пакет: PID, PUSI, ключевой кадр (adaptation field с random access).
    fn pkt(pid: u16, pusi: bool, key: bool) -> Vec<u8> {
        let mut p = vec![0xFFu8; P];
        p[0] = 0x47;
        p[1] = ((pid >> 8) as u8 & 0x1F) | if pusi { 0x40 } else { 0 };
        p[2] = pid as u8;
        if key {
            p[3] = 0x30; // adaptation field + payload
            p[4] = 7;
            p[5] = 0x40; // random_access_indicator
        } else {
            p[3] = 0x10;
        }
        p
    }

    #[test]
    fn splits_on_video_keyframes_only() {
        let mut ts = Vec::new();
        for k in 0..3 {
            // Ключевой кадр видео, потом 200 пакетов видео и 20 звука
            // (звук тоже «ключевой» — по нему резать нельзя).
            ts.extend(pkt(256, true, true));
            for i in 0..220 {
                ts.extend(if i % 11 == 0 { pkt(257, true, true) } else { pkt(256, false, false) });
            }
            let _ = k;
        }
        ts.extend_from_slice(&[0x47, 0x00]); // хвост
        let mb = Arc::new(MemBuf::default());
        mb.attach(0, std::io::Cursor::new(ts));
        std::thread::sleep(std::time::Duration::from_millis(300));
        let st = lock(&mb.st);
        // Видео определяется после 400 пакетов, поэтому первые два «кадра»
        // в один кусок; дальше — ровно по ключевому кадру; по окончании
        // потока последний кусок тоже готов.
        assert_eq!(st.done.len(), 2, "куски: {:?}", st.done.values().map(|v| v.len() / P).collect::<Vec<_>>());
        assert!(st.done.values().all(|c| c[0] == 0x47 && c.len() % P == 0));
        let last = st.done.values().last().unwrap();
        assert_eq!(((last[1] as u16 & 0x1F) << 8) | last[2] as u16, 256, "кусок начинается с ключевого кадра видео");
    }

    #[test]
    fn clearing_after_save_keeps_newer_pieces() {
        let mb = MemBuf::default();
        let put = |g: u32, n: u64| {
            let mut st = lock(&mb.st);
            st.done.insert((g, n), Arc::new(vec![0; 10]));
            st.bytes += 10;
        };
        put(0, 5);
        put(1, 0);
        lock(&mb.st).partial.insert(1, vec![0; 3]);
        lock(&mb.st).bytes += 3;
        let (pieces, upto) = mb.take_last(10);
        assert_eq!((pieces.len(), upto), (3, Some((1, 0))));
        put(1, 1); // дописался, пока шло сохранение
        mb.drop_through(upto.unwrap());
        assert_eq!(lock(&mb.st).done.keys().copied().collect::<Vec<_>>(), [(1, 1)]);
        assert_eq!(mb.bytes(), 13);
        assert!(mb.has_data(1));
    }
}
