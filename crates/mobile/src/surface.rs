//! 同一 Android Surface 供多次连接使用。旧解码器可能仍阻塞在取帧，
//! 在最终交给系统显示时才检查所有权。互斥区不含取帧、解码、手势或网络等待。
use std::sync::{Arc, Mutex, PoisonError};

#[derive(Default)]
pub(crate) struct Surface {
    owner: Mutex<Option<Arc<()>>>,
}

pub(crate) struct Lease {
    surface: Arc<Surface>,
    token: Arc<()>,
}

impl Surface {
    pub(crate) fn claim(self: &Arc<Self>) -> Lease {
        let token = Arc::new(());
        *self.owner.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&token));
        Lease {
            surface: Arc::clone(self),
            token,
        }
    }
}

impl Lease {
    /// 每个出队的缓冲都必须释放一次。过期缓冲只归还，不显示也不计数。
    pub(crate) fn submit<E>(&self, release: impl FnOnce(bool) -> Result<(), E>) -> Result<bool, E> {
        let owner = self
            .surface
            .owner
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let active = owner
            .as_ref()
            .is_some_and(|token| Arc::ptr_eq(token, &self.token));
        release(active)?;
        Ok(active)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn delayed_old_buffers_are_returned_without_being_presented() {
        let surface = Arc::new(Surface::default());
        let one = surface.claim();
        let mut draws = Vec::new();
        let mut log = |draw| {
            draws.push(draw);
            Ok::<(), ()>(())
        };
        assert_eq!(one.submit(&mut log), Ok(true));
        let two = surface.claim();
        assert_eq!(one.submit(&mut log), Ok(false));
        assert_eq!(two.submit(&mut log), Ok(true));
        drop(two);
        assert_eq!(one.submit(log), Ok(false));
        assert_eq!(draws, [true, false, true, false]);
        let last = surface.claim();
        assert_eq!(last.submit(|_| Err("closed")), Err("closed"));
    }
}
