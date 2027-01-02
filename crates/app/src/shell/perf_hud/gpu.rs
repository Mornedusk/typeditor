//! GPU telemetry for the background HUD sampler.

use super::{PerfHudView, REFRESH};
use gpui::{Context, Task};
use std::sync::Arc;

pub(super) struct Slot {
    available: async_channel::Receiver<()>,
    release: async_channel::Sender<()>,
}

impl Default for Slot {
    fn default() -> Self {
        let (release, available) = async_channel::bounded(1);
        release.try_send(()).expect("empty GPU slot");
        Self { available, release }
    }
}

struct Permit(Arc<Slot>);

impl Drop for Permit {
    fn drop(&mut self) {
        self.0.release.try_send(()).expect("held GPU slot");
    }
}

pub(super) fn poll(slot: Arc<Slot>, cx: &mut Context<PerfHudView>) -> Task<()> {
    let executor = cx.background_executor().clone();
    #[cfg(all(test, feature = "desktop", debug_assertions))]
    let probe = cx
        .try_global::<super::poll_tests::Probe>()
        .map(|p| p.gpu.clone());
    cx.spawn(async move |view, cx| {
        // A reopened popup waits here without starting another native worker.
        // The slot stays held through destruction of the previous GPU sampler.
        slot.available.recv().await.expect("open GPU slot");
        let permit = Permit(slot);
        let (requests, pending) = async_channel::bounded(1);
        let (results, samples) = async_channel::bounded(1);
        executor
            .spawn(async move {
                let _permit = permit;
                let mut sampler = GpuSampler::default();
                #[cfg(all(test, feature = "desktop", debug_assertions))]
                let lifetime = Arc::new(());
                while pending.recv().await.is_ok() && !results.is_closed() {
                    #[cfg(all(test, feature = "desktop", debug_assertions))]
                    if let Some(probe) = &probe {
                        probe.pause(Arc::downgrade(&lifetime)).await;
                        assert!(pending.is_empty(), "GPU request queued during a sample");
                        if results.is_closed() {
                            break;
                        }
                    }
                    let sample = sampler.sample();
                    if results.send(sample).await.is_err() {
                        break;
                    }
                }
            })
            .detach();

        while requests.send(()).await.is_ok() {
            let Ok(sample) = samples.recv().await else {
                break;
            };
            if view
                .update(cx, |hud, cx| hud.refresh_gpu(sample, cx))
                .is_err()
            {
                break;
            }
            executor.timer(REFRESH).await;
        }
    })
}

#[cfg(not(target_os = "windows"))]
#[derive(Default)]
pub(super) struct GpuSampler {
    _unsupported: (),
}

#[cfg(not(target_os = "windows"))]
impl GpuSampler {
    pub(super) fn sample(&mut self) -> super::GpuSample {
        super::GpuSample::default()
    }
}

#[cfg(target_os = "windows")]
pub(super) use platform::GpuSampler;

#[cfg(target_os = "windows")]
mod platform {
    use super::super::GpuSample;
    use std::{collections::HashMap, ffi::c_void, mem::MaybeUninit, ptr, slice};
    use windows::{
        Win32::{
            Foundation::{ERROR_SUCCESS, LUID},
            Graphics::Dxgi::{
                CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_ERROR_NOT_FOUND,
                DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_QUERY_VIDEO_MEMORY_INFO, IDXGIAdapter3,
                IDXGIFactory1,
            },
            System::Performance::{
                PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA, PDH_FMT, PDH_FMT_COUNTERVALUE,
                PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_FMT_LARGE, PDH_HCOUNTER,
                PDH_HQUERY, PDH_MORE_DATA, PdhAddEnglishCounterW, PdhCloseQuery,
                PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhOpenQueryW,
            },
        },
        core::{Interface, PCWSTR, w},
    };

    const DEDICATED: PCWSTR = w!(r"\GPU Adapter Memory(*)\Dedicated Usage");
    const ENGINE: PCWSTR = w!(r"\GPU Engine(*)\Utilization Percentage");
    // These Win32 SDK flags are absent from the generated windows bindings.
    const PDH_FMT_NOSCALE: u32 = 0x1000;
    const PDH_FMT_NOCAP100: u32 = 0x8000;

    #[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
    struct AdapterId {
        high: u32,
        low: u32,
    }

    impl From<LUID> for AdapterId {
        fn from(luid: LUID) -> Self {
            Self {
                high: luid.HighPart as u32,
                low: luid.LowPart,
            }
        }
    }

    struct Adapter {
        capacity: u64,
        memory: Option<IDXGIAdapter3>,
    }

    struct Hardware {
        factory: IDXGIFactory1,
        adapters: HashMap<AdapterId, Adapter>,
        counters: Option<Counters>,
    }

    impl Hardware {
        fn discover() -> windows::core::Result<Self> {
            // DXGI supplies owned, thread-safe COM interfaces. All initialization
            // and polling happen in the HUD's background task.
            let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1()? };
            let mut adapters = HashMap::new();
            for index in 0.. {
                // The factory enumerates a fixed snapshot until IsCurrent is false.
                let adapter = match unsafe { factory.EnumAdapters1(index) } {
                    Ok(adapter) => adapter,
                    Err(error) if error.code() == DXGI_ERROR_NOT_FOUND => break,
                    Err(error) => return Err(error),
                };
                let desc = unsafe { adapter.GetDesc1()? };
                if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                    continue;
                }
                let capacity = desc.DedicatedVideoMemory as u64;
                let memory = if capacity == 0 {
                    None
                } else {
                    match adapter.cast() {
                        Ok(memory) => Some(memory),
                        Err(error) => {
                            tracing::debug!(%error, "DXGI adapter omits local memory telemetry");
                            None
                        }
                    }
                };
                adapters.insert(desc.AdapterLuid.into(), Adapter { capacity, memory });
            }
            let counters = if adapters.is_empty() {
                None
            } else {
                Counters::open()
            };
            Ok(Self {
                factory,
                adapters,
                counters,
            })
        }
    }

    #[derive(Default)]
    pub(in crate::shell::perf_hud) struct GpuSampler {
        hardware: Option<Hardware>,
        attempted_discovery: bool,
    }

    impl GpuSampler {
        pub(in crate::shell::perf_hud) fn sample(&mut self) -> GpuSample {
            if !self.attempted_discovery
                || self
                    .hardware
                    .as_ref()
                    .is_some_and(|hardware| !unsafe { hardware.factory.IsCurrent() }.as_bool())
            {
                self.attempted_discovery = true;
                self.hardware = match Hardware::discover() {
                    Ok(hardware) => Some(hardware),
                    Err(error) => {
                        tracing::debug!(%error, "DXGI GPU telemetry unavailable");
                        None
                    }
                };
            }
            let Some(hardware) = &mut self.hardware else {
                return GpuSample::default();
            };
            let Some(counters) = &mut hardware.counters else {
                return GpuSample::default();
            };
            let status = unsafe { PdhCollectQueryData(counters.query.handle()) };
            let has_rate = counters.update_baseline(status);
            if status != ERROR_SUCCESS.0 {
                return GpuSample::default();
            }
            let dedicated = counters
                .dedicated
                .and_then(|counter| {
                    CounterArray::read(counter, PDH_FMT(PDH_FMT_LARGE.0 | PDH_FMT_NOSCALE))
                })
                .and_then(|array| {
                    let rows = array.rows().map(|(name, value)| {
                        // The LARGE format fills largeValue for valid rows.
                        (
                            name,
                            value.map(|value| unsafe { value.Anonymous.largeValue }),
                        )
                    });
                    dedicated_memory(&hardware.adapters, rows, |adapter, node| {
                        let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
                        let memory = adapter.memory.as_ref()?;
                        // The node is identified by PDH's physical adapter index.
                        // DXGI validates both the index and the output parameter.
                        let Ok(()) = (unsafe {
                            memory.QueryVideoMemoryInfo(
                                node,
                                DXGI_MEMORY_SEGMENT_GROUP_LOCAL,
                                &mut info,
                            )
                        }) else {
                            return None;
                        };
                        Some(info.CurrentUsage)
                    })
                });
            let usage = if has_rate {
                counters
                    .engine
                    .and_then(|counter| {
                        CounterArray::read(counter, PDH_FMT(PDH_FMT_DOUBLE.0 | PDH_FMT_NOCAP100))
                    })
                    .and_then(|array| {
                        let rows = array.rows().filter_map(|(name, value)| {
                            // The DOUBLE format fills doubleValue for valid rows.
                            Some((name, unsafe { value?.Anonymous.doubleValue }))
                        });
                        engine_usage(&hardware.adapters, rows)
                    })
            } else {
                None
            };
            GpuSample { usage, dedicated }
        }
    }

    // PDH handles are opaque tokens. Storing their exposed addresses lets the
    // executor move the owning task between workers without sharing a query.
    struct Query {
        handle: usize,
        #[cfg(test)]
        close_status: Option<std::sync::Arc<std::sync::atomic::AtomicU32>>,
    }

    impl Query {
        fn open() -> Result<Self, u32> {
            let mut handle = PDH_HQUERY::default();
            // A null source selects real-time counters from the local machine.
            let status = unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut handle) };
            if status == ERROR_SUCCESS.0 {
                Ok(Self {
                    handle: handle.0.expose_provenance(),
                    #[cfg(test)]
                    close_status: None,
                })
            } else {
                Err(status)
            }
        }

        fn handle(&self) -> PDH_HQUERY {
            PDH_HQUERY(ptr::with_exposed_provenance_mut(self.handle))
        }

        fn add(&self, path: PCWSTR) -> Option<usize> {
            let mut counter = PDH_HCOUNTER::default();
            // Callers supply a static NUL-terminated path and the open query owns
            // every counter returned by PDH.
            let status = unsafe { PdhAddEnglishCounterW(self.handle(), path, 0, &mut counter) };
            if status == ERROR_SUCCESS.0 {
                Some(counter.0.expose_provenance())
            } else {
                tracing::debug!(status, ?path, "GPU performance counter unavailable");
                None
            }
        }
    }

    impl Drop for Query {
        fn drop(&mut self) {
            // Closing the only owner also closes all counters added to it.
            let status = unsafe { PdhCloseQuery(self.handle()) };
            #[cfg(test)]
            if let Some(observed) = &self.close_status {
                observed.store(status, std::sync::atomic::Ordering::Relaxed);
            }
            if status != ERROR_SUCCESS.0 {
                tracing::debug!(status, "Could not close GPU performance counter query");
            }
        }
    }

    struct Counters {
        query: Query,
        dedicated: Option<usize>,
        engine: Option<usize>,
        previous_collection: bool,
    }

    impl Counters {
        fn open() -> Option<Self> {
            let query = match Query::open() {
                Ok(query) => query,
                Err(status) => {
                    tracing::debug!(status, "GPU performance counter query unavailable");
                    return None;
                }
            };
            let dedicated = query.add(DEDICATED);
            let engine = query.add(ENGINE);
            if dedicated.is_none() && engine.is_none() {
                return None;
            }
            Some(Self {
                query,
                dedicated,
                engine,
                previous_collection: false,
            })
        }

        fn update_baseline(&mut self, status: u32) -> bool {
            let collected = status == ERROR_SUCCESS.0;
            std::mem::replace(&mut self.previous_collection, collected) && collected
        }
    }

    struct CounterArray {
        buffer: Vec<MaybeUninit<PDH_FMT_COUNTERVALUE_ITEM_W>>,
        bytes: usize,
        count: usize,
    }

    impl CounterArray {
        fn read(counter: usize, format: PDH_FMT) -> Option<Self> {
            let handle = PDH_HCOUNTER(ptr::with_exposed_provenance_mut::<c_void>(counter));
            let mut bytes = 0;
            let mut count = 0;
            // PDH first reports the byte count including the trailing UTF-16
            // instance names. The second call uses an item-aligned allocation.
            let status = unsafe {
                PdhGetFormattedCounterArrayW(handle, format, &mut bytes, &mut count, None)
            };
            if status != PDH_MORE_DATA || bytes == 0 {
                return None;
            }
            let allocated_bytes = bytes as usize;
            let len = allocated_bytes.div_ceil(size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>());
            let mut buffer = Vec::new();
            if buffer.try_reserve_exact(len).is_err() {
                return None;
            }
            buffer.resize_with(len, MaybeUninit::uninit);
            let status = unsafe {
                PdhGetFormattedCounterArrayW(
                    handle,
                    format,
                    &mut bytes,
                    &mut count,
                    Some(buffer.as_mut_ptr().cast()),
                )
            };
            let (bytes, count) = (bytes as usize, count as usize);
            // Instance churn can invalidate the size probe. The next collection
            // starts with a fresh probe and never reads a partial array.
            if status != ERROR_SUCCESS.0
                || bytes > allocated_bytes
                || count > bytes / size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>()
            {
                return None;
            }
            Some(Self {
                buffer,
                bytes,
                count,
            })
        }

        fn rows(&self) -> impl Iterator<Item = (String, Option<&PDH_FMT_COUNTERVALUE>)> {
            let base = self.buffer.as_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
            // The successful call initialized the validated prefix of items.
            let items = unsafe { slice::from_raw_parts(base, self.count) };
            let items_end = self.count * size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>();
            items.iter().filter_map(move |item| {
                let value = matches!(
                    item.FmtValue.CStatus,
                    PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA
                )
                .then_some(&item.FmtValue);
                let offset = item.szName.0.addr().checked_sub(base.addr())?;
                if offset < items_end
                    || offset >= self.bytes
                    || !offset.is_multiple_of(align_of::<u16>())
                {
                    return None;
                }
                // The successful PDH call returns initialized NUL-terminated
                // names inside this allocation. Walk only through the terminator
                // and bound all reads by the byte count, excluding any padding.
                let name = unsafe { base.cast::<u8>().add(offset).cast::<u16>() };
                for len in 0..(self.bytes - offset) / size_of::<u16>() {
                    if unsafe { name.add(len).read() } == 0 {
                        return String::from_utf16(unsafe { slice::from_raw_parts(name, len) })
                            .ok()
                            .map(|name| (name, value));
                    }
                }
                None
            })
        }
    }

    fn adapter_instance(name: &str) -> Option<(AdapterId, u32, Option<&str>)> {
        let mut fields = name.strip_prefix("luid_")?.splitn(5, '_');
        let hex = |part: &str| {
            let digits = part.strip_prefix("0x")?;
            (digits.len() == 8)
                .then(|| u32::from_str_radix(digits, 16).ok())
                .flatten()
        };
        let high = hex(fields.next()?)?;
        let low = hex(fields.next()?)?;
        if fields.next()? != "phys" {
            return None;
        }
        let node = fields.next()?.parse().ok()?;
        Some((AdapterId { high, low }, node, fields.next()))
    }

    fn engine_instance(name: &str) -> Option<(AdapterId, &str)> {
        let (pid, adapter) = name.strip_prefix("pid_")?.split_once('_')?;
        pid.parse::<u32>().ok()?;
        let (id, _, engine) = adapter_instance(adapter)?;
        let (index, kind) = engine?.strip_prefix("eng_")?.split_once("_engtype_")?;
        index.parse::<u32>().ok()?;
        (!kind.is_empty()).then_some((id, kind))
    }

    fn engine_usage(
        adapters: &HashMap<AdapterId, Adapter>,
        rows: impl IntoIterator<Item = (impl AsRef<str>, f64)>,
    ) -> Option<f32> {
        let mut sums = HashMap::<AdapterId, HashMap<String, f64>>::new();
        for (name, usage) in rows {
            if !usage.is_finite() || usage < 0. {
                continue;
            }
            if let Some((id, kind)) = engine_instance(name.as_ref())
                && adapters.contains_key(&id)
            {
                let engines = sums.entry(id).or_default();
                if let Some(total) = engines.get_mut(kind) {
                    *total += usage;
                } else {
                    engines.insert(kind.to_owned(), usage);
                }
            }
        }
        sums.into_values()
            .flat_map(HashMap::into_values)
            .reduce(f64::max)
            .map(|usage| usage.min(100.) as f32)
    }

    fn dedicated_memory(
        adapters: &HashMap<AdapterId, Adapter>,
        rows: impl IntoIterator<Item = (impl AsRef<str>, Option<i64>)>,
        app_usage: impl Fn(&Adapter, u32) -> Option<u64>,
    ) -> Option<(u64, u64, u64)> {
        let mut nodes = HashMap::new();
        for (name, usage) in rows {
            if let Some((id, node, None)) = adapter_instance(name.as_ref())
                && adapters
                    .get(&id)
                    .is_some_and(|adapter| adapter.capacity > 0)
                && nodes
                    .insert(
                        (id, node),
                        usage.and_then(|usage| u64::try_from(usage).ok()),
                    )
                    .is_some()
            {
                // A duplicate physical-node row cannot be attributed reliably.
                return None;
            }
        }
        let (mut app, mut host, mut capacity) = (0u64, 0u64, 0u64);
        for (id, adapter) in adapters.iter().filter(|(_, adapter)| adapter.capacity > 0) {
            if !nodes.contains_key(&(*id, 0)) {
                return None;
            }
            capacity = capacity.checked_add(adapter.capacity)?;
        }
        for ((id, node), usage) in nodes {
            host = host.checked_add(usage?)?;
            app = app.checked_add(app_usage(adapters.get(&id)?, node)?)?;
        }
        (capacity > 0).then_some((app, host, capacity))
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::sync::{
            Arc,
            atomic::{AtomicU32, Ordering},
        };
        use windows::Win32::System::Performance::PDH_NO_DATA;

        const FIRST: AdapterId = AdapterId {
            high: u32::MAX,
            low: 0xabcd,
        };
        const SECOND: AdapterId = AdapterId { high: 0, low: 2 };
        const MEM_FIRST: &str = "luid_0xffffffff_0x0000ABCD_phys_0";
        const MEM_FIRST_NODE_1: &str = "luid_0xffffffff_0x0000abcd_phys_1";
        const MEM_SECOND: &str = "luid_0x00000000_0x00000002_phys_0";
        const MEM_UNKNOWN: &str = "luid_0x00000000_0x00000003_phys_0";
        const ENGINE_FIRST: &str =
            "pid_17_luid_0xffffffff_0x0000abcd_phys_0_eng_2_engtype_jpeg_decode_0";
        const ENGINE_SAME_TYPE: &str =
            "pid_59_luid_0xffffffff_0x0000abcd_phys_1_eng_5_engtype_jpeg_decode_0";
        const ENGINE_OTHER_TYPE: &str =
            "pid_17_luid_0xffffffff_0x0000abcd_phys_0_eng_3_engtype_High Priority 3D";
        const ENGINE_SECOND: &str =
            "pid_17_luid_0x00000000_0x00000002_phys_0_eng_2_engtype_jpeg_decode_0";
        const ENGINE_UNKNOWN: &str =
            "pid_17_luid_0x00000000_0x00000003_phys_0_eng_2_engtype_jpeg_decode_0";

        fn adapters() -> HashMap<AdapterId, Adapter> {
            [
                (
                    FIRST,
                    Adapter {
                        capacity: 1024,
                        memory: None,
                    },
                ),
                (
                    SECOND,
                    Adapter {
                        capacity: 2048,
                        memory: None,
                    },
                ),
            ]
            .into()
        }

        #[test]
        fn parses_signed_dxgi_luids_and_pdh_instance_boundaries() {
            let dxgi = LUID {
                HighPart: -1,
                LowPart: 0xabcd,
            };
            assert_eq!(AdapterId::from(dxgi), FIRST);
            assert_eq!(adapter_instance(MEM_FIRST), Some((FIRST, 0, None)));
            assert_eq!(
                engine_instance(ENGINE_FIRST),
                Some((FIRST, "jpeg_decode_0"))
            );
            assert_eq!(
                engine_instance(ENGINE_OTHER_TYPE),
                Some((FIRST, "High Priority 3D"))
            );
            assert!(adapter_instance("luid_0x00000000_0x0000000G_phys_0").is_none());
            assert!(adapter_instance("luid_0x00000000_0x00000002_physical_0").is_none());
            assert!(
                engine_instance("pid_3_luid_0xffffffff_0x0000abcd_phys_0_eng_2_engtype_").is_none()
            );
            assert!(engine_instance(MEM_FIRST).is_none());
        }

        #[test]
        fn usage_sums_only_matching_adapter_and_engine_types() {
            let adapters = adapters();
            assert_eq!(
                engine_usage(
                    &adapters,
                    [
                        (ENGINE_FIRST, 28.),
                        (ENGINE_SAME_TYPE, 35.),
                        (ENGINE_OTHER_TYPE, 55.),
                        (ENGINE_SECOND, 60.),
                        (ENGINE_UNKNOWN, 99.),
                        (ENGINE_FIRST, f64::NAN),
                        (ENGINE_OTHER_TYPE, f64::INFINITY),
                        (ENGINE_SECOND, -1.),
                    ]
                ),
                Some(63.)
            );
            assert_eq!(
                engine_usage(&adapters, [(ENGINE_FIRST, 80.), (ENGINE_SAME_TYPE, 35.)]),
                Some(100.)
            );
            assert_eq!(engine_usage(&adapters, [(ENGINE_FIRST, 0.)]), Some(0.));
            assert_eq!(
                engine_usage(&adapters, [(ENGINE_UNKNOWN, 50.), (ENGINE_FIRST, -1.)]),
                None
            );
            assert_eq!(engine_usage(&HashMap::new(), [(ENGINE_FIRST, 50.)]), None);
        }

        #[test]
        fn dedicated_usage_requires_matching_complete_memory_data() {
            let adapters = adapters();
            let app = |_: &Adapter, node| Some(10 + u64::from(node));
            let rows = [
                (MEM_FIRST, Some(256)),
                (MEM_FIRST_NODE_1, Some(128)),
                (MEM_SECOND, Some(0)),
            ];
            assert_eq!(
                dedicated_memory(&adapters, rows, app),
                Some((31, 384, 3072))
            );
            assert_eq!(
                dedicated_memory(
                    &adapters,
                    [(MEM_FIRST, Some(0)), (MEM_UNKNOWN, Some(50))],
                    app
                ),
                None
            );
            assert_eq!(
                dedicated_memory(
                    &adapters,
                    [(MEM_FIRST, Some(-1)), (MEM_SECOND, Some(100))],
                    app
                ),
                None
            );
            assert_eq!(
                dedicated_memory(&adapters, [rows[0], (MEM_FIRST_NODE_1, None), rows[2]], app),
                None
            );
            assert_eq!(
                dedicated_memory(&adapters, [rows[0], rows[0], rows[2]], app),
                None
            );
            assert_eq!(dedicated_memory(&adapters, rows, |_, _| None), None);
            assert_eq!(
                dedicated_memory(&adapters, rows, |_, _| Some(u64::MAX)),
                None
            );
        }

        #[test]
        fn rate_requires_two_successful_collections_after_start_or_failure() -> Result<(), u32> {
            let mut counters = Counters {
                query: Query::open()?,
                dedicated: None,
                engine: None,
                previous_collection: false,
            };
            assert!(!counters.update_baseline(PDH_NO_DATA));
            assert!(!counters.update_baseline(ERROR_SUCCESS.0));
            assert!(counters.update_baseline(ERROR_SUCCESS.0));
            assert!(!counters.update_baseline(PDH_NO_DATA));
            assert!(!counters.update_baseline(ERROR_SUCCESS.0));
            assert!(counters.update_baseline(ERROR_SUCCESS.0));
            Ok(())
        }

        #[test]
        fn a_failed_counter_registration_still_releases_the_query() -> Result<(), u32> {
            let mut query = Query::open()?;
            let status = Arc::new(AtomicU32::new(u32::MAX));
            query.close_status = Some(Arc::clone(&status));
            assert!(query.add(w!("")).is_none());
            assert_eq!(status.load(Ordering::Relaxed), u32::MAX);
            drop(query);
            assert_eq!(status.load(Ordering::Relaxed), ERROR_SUCCESS.0);
            Ok(())
        }

        #[test]
        fn windows_live_sample_has_a_cold_baseline_and_sane_values() {
            let mut sampler = GpuSampler::default();
            let first = sampler.sample();
            assert_eq!(first.usage, None);
            let next = sampler.sample();
            assert!(next.usage.is_none_or(|usage| (0. ..=100.).contains(&usage)));
            for sample in [first, next] {
                if let Some((_, _, capacity)) = sample.dedicated {
                    assert!(capacity > 0);
                }
            }
            let close_status = sampler
                .hardware
                .as_mut()
                .and_then(|hardware| hardware.counters.as_mut())
                .map(|counters| {
                    let status = Arc::new(AtomicU32::new(u32::MAX));
                    counters.query.close_status = Some(Arc::clone(&status));
                    status
                });
            drop(sampler);
            let closed = close_status.map(|status| {
                let status = status.load(Ordering::Relaxed);
                assert_eq!(status, ERROR_SUCCESS.0);
                status
            });
            eprintln!("Windows GPU probe first={first:?}, next={next:?}, PDH close={closed:?}");
        }
    }
}
