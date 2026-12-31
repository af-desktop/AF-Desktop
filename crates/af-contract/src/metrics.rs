use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub at_ms: u64,
    pub cpu_percent: Option<u8>,
    pub memory_percent: Option<u8>,
    pub process_working_set_bytes: Option<u64>,
    pub upload_bytes_per_second: Option<f64>,
    pub download_bytes_per_second: Option<f64>,
    pub gpu_percent: Option<u8>,
}
