
<div align="center">

<img width=150 height=150 src="assets/wvt-icon.png">

# wvt — IQ waveform visualization tool

</div>

<img src="assets/screenshot.png"> 

`wvt` is a desktop tool to examine IQ recordings from software-defined radios, for Linux, macOS and Windows.

`wvt` streams from an RTL-SDR v3, USRP (B200 family, N3xx, X3xx, X4xx), Signal Hound or Epiq (third party libraries required, not provided), and records the   stream to SigMF or raw IQ files. It can send the stream over ZMQ to another `wvt` or to other programs such as GNU Radio, and receive samples over ZMQ from them. 

`wvt` can generate signals in CW, pulsed, swept, playback and chain together waveforms, to a file (for canned playback), to the live view (for real time signal generation) and transmitted with a compatible SDR. 

Support for NVIDIA GPUs and Metal on Apple GPUs.

## Quick start

Install Rust from [rustup.rs](https://rustup.rs) and a C++ compiler, and on Linux also pkg-config and the ALSA headers.

```sh
cd rust
cargo run --release -p wvt-cli --features window
```

This build has the file viewer, the simulator, the network stream and the signal generator. Radios and GPU processing need more features and libraries.

Refer to the [Getting Started](https://wvt.readthedocs.io/en/latest/MANUAL.html#part-1-getting-started) section for more details on build requirements. 

## Documentation

Comprehensive documentation and walkthroughs can be found on [readthedocs.io](https://wvt.readthedocs.io/en/latest/)

## License

wvt is released under the [MIT License](LICENSE). Refer to [Third Party Notices](THIRD_PARTY_NOTICES.md) for the licenses associated wtih bundled third-party code. 
