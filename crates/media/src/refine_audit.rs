//! H.264 实验专用。只允许在隔离的软件回放中测量被拦截的下一步。
#[derive(Debug)]
pub struct Attempt {
    pub frame_id: u32,
    pub at_us: u64,
    pub submitted: u64,
    pub limit: u64,
    pub bytes: usize,
    pub key: bool,
}

pub fn capture<T>(_copies: usize, run: impl FnOnce() -> T) -> Result<(T, Vec<Attempt>), String> {
    Ok((run(), Vec::new()))
}
