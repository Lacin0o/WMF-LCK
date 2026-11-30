// WMF Control (Windows Mac Fan Control) - MIT License
//! Effective CPU clock (average of all cores), the same value Task Manager shows.
//!
//! Windows performance counters (PDH):
//!   effective MHz = "Processor Frequency" (base clock) × "% Processor Performance" / 100
//! "% Processor Performance" goes above 100 % in turbo, so it is read without the
//! usual 100 % cap. English counter names are used, so it also works on a Slovak
//! (or any other language) Windows.

pub struct CpuFreq {
    #[cfg(windows)]
    query: usize,
    #[cfg(windows)]
    perf: usize,
    #[cfg(windows)]
    base: usize,
}

#[cfg(windows)]
impl CpuFreq {
    pub fn new() -> Option<Self> {
        use windows_sys::Win32::System::Performance::{PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhOpenQueryW};
        let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
        unsafe {
            let mut query = std::ptr::null_mut();
            if PdhOpenQueryW(std::ptr::null(), 0, &mut query) != 0 {
                return None;
            }
            let mut perf = std::ptr::null_mut();
            let mut base = std::ptr::null_mut();
            let p1 = wide("\\Processor Information(_Total)\\% Processor Performance");
            let p2 = wide("\\Processor Information(_Total)\\Processor Frequency");
            if PdhAddEnglishCounterW(query, p1.as_ptr(), 0, &mut perf) != 0 || PdhAddEnglishCounterW(query, p2.as_ptr(), 0, &mut base) != 0 {
                PdhCloseQuery(query);
                return None;
            }
            // rate counters need a first sample
            PdhCollectQueryData(query);
            Some(CpuFreq { query: query as usize, perf: perf as usize, base: base as usize })
        }
    }

    /// Average effective clock of all cores in MHz.
    pub fn read_mhz(&mut self) -> Option<f64> {
        use windows_sys::Win32::System::Performance::{PDH_FMT_COUNTERVALUE, PDH_FMT_DOUBLE, PdhCollectQueryData, PdhGetFormattedCounterValue};
        const PDH_FMT_NOCAP100: u32 = 0x0000_8000;
        unsafe {
            if PdhCollectQueryData(self.query as _) != 0 {
                return None;
            }
            let read = |counter: usize, fmt: u32| -> Option<f64> {
                let mut v: PDH_FMT_COUNTERVALUE = std::mem::zeroed();
                let mut ty = 0u32;
                if PdhGetFormattedCounterValue(counter as _, fmt, &mut ty, &mut v) != 0 || v.CStatus > 1 {
                    return None;
                }
                Some(v.Anonymous.doubleValue)
            };
            let perf = read(self.perf, PDH_FMT_DOUBLE | PDH_FMT_NOCAP100)?;
            let base = read(self.base, PDH_FMT_DOUBLE)?;
            let mhz = base * perf / 100.0;
            (mhz.is_finite() && (100.0..=8000.0).contains(&mhz)).then_some(mhz)
        }
    }
}

#[cfg(windows)]
impl Drop for CpuFreq {
    fn drop(&mut self) {
        unsafe { windows_sys::Win32::System::Performance::PdhCloseQuery(self.query as _) };
    }
}

#[cfg(not(windows))]
impl CpuFreq {
    pub fn new() -> Option<Self> {
        None
    }
    pub fn read_mhz(&mut self) -> Option<f64> {
        None
    }
}
