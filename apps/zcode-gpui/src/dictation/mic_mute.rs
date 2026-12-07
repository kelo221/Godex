//! Unmutes a muted default microphone for one dictation and mutes it again
//! afterwards (DICTATION.md "Muted microphone"). Windows only; elsewhere a no-op.
//! COM objects aren't `Send`: create and drop the guard on the capture thread.

pub(crate) struct MuteGuard {
    #[cfg(windows)]
    inner: Option<windows_impl::Restore>,
}

impl MuteGuard {
    /// Unmutes the default capture endpoint if it is muted. Errors are
    /// reported, not fatal: dictation then runs with the device as it is.
    pub(crate) fn unmute_default() -> Self {
        #[cfg(windows)]
        {
            match windows_impl::unmute() {
                Ok(inner) => Self { inner },
                Err(error) => {
                    eprintln!("[zcode-gpui] dictation: couldn't check microphone mute: {error}");
                    Self { inner: None }
                }
            }
        }
        #[cfg(not(windows))]
        Self {}
    }

    /// True when this guard unmuted the mic and will mute it again.
    #[cfg(test)]
    pub(crate) fn changed(&self) -> bool {
        #[cfg(windows)]
        return self.inner.as_ref().is_some_and(|r| r.unmuted);
        #[cfg(not(windows))]
        false
    }
}

#[cfg(windows)]
impl Drop for MuteGuard {
    fn drop(&mut self) {
        if let Some(restore) = self.inner.take() {
            restore.finish();
        }
    }
}

#[cfg(windows)]
mod windows_impl {
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    use windows::Win32::Media::Audio::{
        IMMDeviceEnumerator, MMDeviceEnumerator, eCapture, eConsole,
    };
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
    };

    /// The endpoint to mute again, and whether COM needs uninitializing.
    pub(super) struct Restore {
        volume: IAudioEndpointVolume,
        pub(super) unmuted: bool,
        com: bool,
    }

    /// Same apartment mode cpal uses on its threads, so the two calls nest.
    fn com_init() -> bool {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok()
    }

    pub(super) fn unmute() -> windows::core::Result<Option<Restore>> {
        let com = com_init();
        let result = (|| unsafe {
            let devices: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            // cpal's default input is the eConsole capture default too.
            let device = devices.GetDefaultAudioEndpoint(eCapture, eConsole)?;
            let volume: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None)?;
            let unmuted = volume.GetMute()?.as_bool();
            if unmuted {
                volume.SetMute(false, std::ptr::null())?;
            }
            Ok(Restore {
                volume,
                unmuted,
                com,
            })
        })();
        match result {
            Ok(restore) => Ok(Some(restore)),
            Err(error) => {
                if com {
                    unsafe { CoUninitialize() };
                }
                Err(error)
            }
        }
    }

    impl Restore {
        pub(super) fn finish(self) {
            // Only undo our own change: if the user muted it meanwhile, it
            // stays muted; if it was never muted, it is left alone.
            if self.unmuted
                && let Err(error) = unsafe { self.volume.SetMute(true, std::ptr::null()) }
            {
                eprintln!("[zcode-gpui] dictation: couldn't mute the microphone again: {error}");
            }
            let com = self.com;
            drop(self.volume);
            if com {
                unsafe { CoUninitialize() };
            }
        }
    }
}
