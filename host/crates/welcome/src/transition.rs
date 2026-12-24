//! Serialize explicit entry, restart and environment changes.
#[derive(Default)]
pub struct NavigatorLaunchLock {
    lock: std::sync::Arc<tokio::sync::Mutex<()>>,
}

impl NavigatorLaunchLock {
    pub fn try_acquire(&self) -> Result<tokio::sync::MutexGuard<'_, ()>, String> {
        self.lock.try_lock().map_err(|_| "A launch or reset is already in progress".into())
    }

    pub fn try_acquire_owned(&self) -> Result<tokio::sync::OwnedMutexGuard<()>, String> {
        self.lock
            .clone()
            .try_lock_owned()
            .map_err(|_| "A launch or reset is already in progress".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn launch_and_restart_cannot_overlap() {
        let lock = NavigatorLaunchLock::default();
        let launch = lock.try_acquire().unwrap();
        assert!(lock.try_acquire().is_err());
        drop(launch);
        assert!(lock.try_acquire().is_ok());
        let reset = lock.try_acquire_owned().unwrap();
        assert!(lock.try_acquire().is_err());
        assert!(lock.try_acquire_owned().is_err());
        drop(reset);
        assert!(lock.try_acquire().is_ok());
    }
}
