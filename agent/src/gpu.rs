//! NVIDIA GPUs through NVML, loaded at run time. No NVIDIA driver -> no GPUs, no error.
//! Fields the driver does not support (DGX Spark reports no framebuffer memory) become None.

use crate::report::Gpu;
use crate::system::Collector;

#[cfg(target_os = "linux")]
mod imp {
    use std::collections::HashMap;
    use std::time::{Duration, Instant};

    use nvml_wrapper::enum_wrappers::device::TemperatureSensor;
    use nvml_wrapper::enums::device::UsedGpuMemory;
    use nvml_wrapper::Nvml;

    use crate::report::{Gpu, GpuProc};
    use crate::system::Collector;

    pub struct Gpus {
        nvml: Option<Nvml>,
        last_try: Option<Instant>,
    }

    impl Gpus {
        pub fn new() -> Self {
            let mut g = Gpus { nvml: None, last_try: None };
            g.ensure();
            g
        }

        fn ensure(&mut self) {
            if self.nvml.is_some() {
                return;
            }
            if let Some(t) = self.last_try {
                if t.elapsed() < Duration::from_secs(300) {
                    return;
                }
            }
            self.last_try = Some(Instant::now());
            self.nvml = Nvml::init().ok();
        }

        pub fn read(&mut self, sys: &mut Collector) -> Vec<Gpu> {
            self.ensure();
            let Some(nvml) = self.nvml.as_ref() else { return vec![] };
            let count = nvml.device_count().unwrap_or(0);
            let mut out = Vec::new();
            for i in 0..count.min(16) {
                let Ok(dev) = nvml.device_by_index(i) else { continue };
                let mem = dev.memory_info().ok();
                // pid -> memory, from compute and graphics process lists.
                let mut procs: HashMap<u32, Option<u64>> = HashMap::new();
                for list in [dev.running_compute_processes(), dev.running_graphics_processes()] {
                    if let Ok(ps) = list {
                        for p in ps {
                            let m = match p.used_gpu_memory {
                                UsedGpuMemory::Used(b) => Some(b),
                                UsedGpuMemory::Unavailable => None,
                            };
                            let e = procs.entry(p.pid).or_insert(None);
                            if m.is_some() {
                                *e = m;
                            }
                        }
                    }
                }
                let mut plist: Vec<GpuProc> = procs
                    .into_iter()
                    .map(|(pid, mem_b)| GpuProc { name: sys.proc_name(pid), mem_b })
                    .collect();
                plist.sort_by(|a, b| b.mem_b.cmp(&a.mem_b));
                plist.truncate(32);
                out.push(Gpu {
                    index: i,
                    name: crate::report::clean_path(&dev.name().unwrap_or_else(|_| "NVIDIA GPU".into())),
                    util_pct: dev.utilization_rates().ok().map(|u| u.gpu),
                    mem_total_b: mem.as_ref().map(|m| m.total).filter(|t| *t > 0),
                    mem_used_b: mem.as_ref().filter(|m| m.total > 0).map(|m| m.used),
                    temp_c: dev.temperature(TemperatureSensor::Gpu).ok(),
                    power_w: dev.power_usage().ok().map(|mw| mw as f32 / 1000.0),
                    procs: plist,
                });
            }
            out
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod imp {
    use crate::report::Gpu;
    use crate::system::Collector;

    /// Apple GPU stats need root (powermetrics); v1 reports none on macOS.
    pub struct Gpus;

    impl Gpus {
        pub fn new() -> Self {
            Gpus
        }
        pub fn read(&mut self, _sys: &mut Collector) -> Vec<Gpu> {
            vec![]
        }
    }
}

pub struct Gpus(imp::Gpus);

impl Gpus {
    pub fn new() -> Self {
        Gpus(imp::Gpus::new())
    }
    pub fn read(&mut self, sys: &mut Collector) -> Vec<Gpu> {
        self.0.read(sys)
    }
}
