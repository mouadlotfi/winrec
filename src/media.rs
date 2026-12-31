pub enum MediaMsg {
    Video { data: Vec<u8>, pts: i64, dur: i64 },
    Audio { data: Vec<u8>, frames: u32 },
}
