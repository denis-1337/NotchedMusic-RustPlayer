// SPDX-License-Identifier: Apache-2.0
//! Audio plumbing: the lock-free ring buffer and the output device.

pub mod device;
pub mod ring;

pub use device::{
    AudioCore, AudioError, DeviceInfo, OFFERED_RATES, Sink, backend_name, default_device_name,
    list_devices,
};
pub use ring::{Reader, Writer, ring};
