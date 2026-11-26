//! The GPU the tests draw on, opened through GBM and through Vulkan with
//! the validation layer, whose errors fail the test.

use std::{fs::File, sync::Arc};

use meridian_vulkan::{Device, Priority};

fn render_node() -> File {
    let mut nodes: Vec<_> = std::fs::read_dir("/dev/dri")
        .expect("/dev/dri")
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("renderD"))
        })
        .collect();
    nodes.sort();
    let node = nodes.first().expect("a render node");
    File::options()
        .read(true)
        .write(true)
        .open(node)
        .expect("the render node opens")
}

pub struct Gpu {
    pub gbm: gbm::Device<File>,
    pub vulkan: Arc<Device>,
}

impl Drop for Gpu {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            assert_eq!(self.vulkan.validation_errors(), 0, "Vulkan was used right");
        }
    }
}

pub fn gpu() -> Gpu {
    // The validation layer's messages, shown with the failing test.
    let _ = tracing_subscriber::fmt().with_test_writer().try_init();
    let file = render_node();
    let node = rustix::fs::fstat(&file).expect("the node stats").st_rdev;
    let vulkan =
        Device::open(Some(node), Priority::Normal, true).expect("Vulkan opens the render node");
    let gbm = gbm::Device::new(file).expect("GBM on the render node");
    Gpu { gbm, vulkan }
}
