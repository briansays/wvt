//! Live streams: the devices without hardware, the publisher and the receiver of network
//! streams, and the engine that connects a device to its readers.
pub mod device;
pub mod live;
pub mod publish;
pub mod receive;
pub mod signals;
pub mod synthetic;
#[cfg(feature = "zmq")]
pub mod zmq;
