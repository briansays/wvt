
<center><img width=150 height=150 src="assets/wvt-icon.png"></center>

# <center>wvt — IQ waveform visualization tool</center>

A desktop tool to examine raw IQ recordings from software-defined radios, for Linux (X11), macOS and Windows.

`wvt` streams from an RTL-SDR v3, USRP (B200 family, N3xx, X3xx, X4xx), Signal Hound or Epiq (third party libraries required, not provided), and records the   stream to SigMF or raw IQ files. It can send the stream over ZMQ to another `wvt` or to other programs such as GNU Radio, and receive samples over ZMQ from them. 

`wvt` can generate signals in CW, pulsed, swept, playback and chain together waveforms, to a file (for canned playback), to the live view (for real time signal generation) and transmitted with a compatible SDR. 

Support for NVIDIA GPUs and Metal on Apple GPUs.

## Quick start

Install a C++20 compiler, CMake 3.16 or later, and on Linux the X11 and OpenGL development packages.

```sh
scripts/build.sh
```

Refer to the [Getting Started](docs/MANUAL.md#part-1-getting-started) section for more details on build requirements. 

## Documentation

The documentation is the [wvt User Manual](docs/MANUAL.md). To make the HTML pages with Sphinx:

```sh
pip install -r docs/requirements.txt
sphinx-build -W -b html docs build/docs      # then open build/docs/index.html
```

## License

wvt is released under the [MIT License](LICENSE).

The bundled third-party code in [`third_party/`](third_party) keeps its own licenses:
[Dear ImGui](third_party/imgui/LICENSE.txt) (MIT), [ImPlot](third_party/implot/LICENSE) (MIT),
[miniaudio](third_party/miniaudio/LICENSE) (public domain or MIT-0),
[stb_image_write](third_party/stb/stb_image_write.h) (public domain or MIT) and
[Native File Dialog](third_party/nativefiledialog/LICENSE) (zlib).
