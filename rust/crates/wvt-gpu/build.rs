//! Builds the GPU kernels (rust/kernels) and the C functions around them.
fn main() {
    #[cfg(feature = "gpu")]
    gpu::build();
}

#[cfg(feature = "gpu")]
mod gpu {
    use std::env;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    const SHIM: &str = "../../cpp/gpu_shim.cpp";
    /// The first one has the headers for a file that Rust has mapped, in place of those of the C++ program.
    const INCLUDE: [&str; 2] = ["../../cpp/gpu", "../../kernels"];

    pub fn build() {
        for used in [SHIM, INCLUDE[0], INCLUDE[1]] {
            println!("cargo:rerun-if-changed={used}");
        }
        let mut b = cc::Build::new();
        b.cpp(true).std("c++20").includes(INCLUDE).file(SHIM);
        if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
            // Two builds: the shim is no Objective-C.
            b.compile("wvt_gpu_shim");
            let mut metal = cc::Build::new();
            metal.cpp(true).std("c++20").includes(INCLUDE).file("../../kernels/gpu/gpu_metal.mm").flag("-fobjc-arc");
            metal.compile("wvt_gpu_metal");
            for name in ["Foundation", "Metal", "MetalPerformanceShaders", "MetalPerformanceShadersGraph"] {
                println!("cargo:rustc-link-lib=framework={name}");
            }
        } else {
            cuda(b);
        }
    }

    fn run(c: &mut Command) -> String {
        let out = c.output().unwrap_or_else(|e| panic!("cannot run {c:?}: {e}"));
        let (text, err) = (String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success(), "{c:?} failed:\n{text}{err}");
        text.into_owned()
    }
    /// The folder of the CUDA toolkit.
    fn toolkit() -> PathBuf {
        for name in ["CUDA_HOME", "CUDA_PATH"] {
            println!("cargo:rerun-if-env-changed={name}");
        }
        let nvcc = |dir: &Path| dir.join("bin").join(format!("nvcc{}", env::consts::EXE_SUFFIX)).exists();
        let given = ["CUDA_HOME", "CUDA_PATH"].into_iter().filter_map(env::var_os).map(PathBuf::from);
        let path = env::var_os("PATH").unwrap_or_default();
        let on_path = env::split_paths(&path).filter_map(|p| Some(p.parent()?.to_owned()));
        let mut all = given.chain(on_path).chain([PathBuf::from("/usr/local/cuda")]);
        all.find(|d| nvcc(d)).unwrap_or_else(|| {
            panic!("the feature gpu needs the CUDA toolkit 12.0 or later (nvcc on the PATH, or CUDA_HOME)")
        })
    }
    /// 12.8 is (12, 8).
    fn version(nvcc: &Path) -> (u32, u32) {
        let text = run(Command::new(nvcc).arg("--version"));
        let found = text.split("release ").nth(1).and_then(|t| {
            let (major, rest) = t.split_once('.')?;
            let minor = rest.split(|c: char| !c.is_ascii_digit()).next()?;
            Some((major.parse().ok()?, minor.parse().ok()?))
        });
        found.unwrap_or_else(|| panic!("no version in:\n{text}"))
    }

    fn cuda(mut b: cc::Build) {
        let home = toolkit();
        let nvcc = home.join("bin/nvcc");
        let version = version(&nvcc);
        assert!(version >= (12, 0), "CUDA {}.{} is older than 12.0", version.0, version.1);
        let windows = env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");
        // The packages of Debian and Ubuntu are in /usr, with the libraries in the folder of the system;
        // /usr/lib64 is there too, without them.
        let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
        let system = format!("lib/{arch}-linux-gnu");
        let folders: &[&str] = if windows { &["lib/x64"] } else { &["lib64", "lib", &system] };
        let file = if windows { "cufft.lib" } else { "libcufft_static.a" };
        let lib = folders.iter().map(|l| home.join(l)).find(|l| l.join(file).exists());
        let lib = lib.unwrap_or_else(|| panic!("no {file} in {folders:?} of the CUDA toolkit {}", home.display()));

        // As in CMakeLists.txt: RTX 20xx to 40xx, A100 and H100, and PTX for newer GPUs.
        println!("cargo:rerun-if-env-changed=WVT_CUDA_ARCHS");
        let newest = if version >= (12, 8) {
            "75-real 80-real 86-real 89-real 90-real 120"
        } else {
            "75-real 80-real 86-real 89-real 90"
        };
        let archs = env::var("WVT_CUDA_ARCHS").unwrap_or_else(|_| newest.into());
        let code = |a: &str| {
            let (n, real) = a.split_once('-').map_or((a, false), |(n, kind)| (n, kind == "real"));
            let ptx = if real { String::new() } else { format!("compute_{n},") };
            format!("--generate-code=arch=compute_{n},code=[{ptx}sm_{n}]")
        };
        let codes: Vec<String> = archs.split_whitespace().map(code).collect();
        let out = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
        let (object, device) = (out.join("gpu_cuda.o"), out.join("gpu_cuda_link.o"));
        let host = if windows { "-Xcompiler=/MD,/EHsc" } else { "-Xcompiler=-fPIC" };
        let includes = INCLUDE.map(|i| format!("-I{i}"));
        let mut compile = Command::new(&nvcc);
        compile.args(["-O3", "-std=c++20", "-rdc=true", host]).args(&codes).args(&includes);
        run(compile.args(["-c", "../../kernels/gpu/gpu_cuda.cu", "-o"]).arg(&object));
        // The static cuFFT has code for the GPU, which is linked first. It is not for Windows.
        let fft = if windows { "cufft" } else { "cufft_static" };
        let mut link = Command::new(&nvcc);
        link.args(["-dlink", host]).args(&codes).arg(&object).arg(format!("-L{}", lib.display()));
        run(link.arg(format!("-l{fft}")).arg("-o").arg(&device));
        b.object(&object).object(&device).compile("wvt_gpu");

        println!("cargo:rustc-link-search=native={}", lib.display());
        if windows {
            println!("cargo:rustc-link-lib=cufft");
            println!("cargo:rustc-link-lib=static=cudart_static");
        } else {
            for name in ["cufft_static", "culibos", "cudart_static"] {
                println!("cargo:rustc-link-lib=static={name}");
            }
            for name in ["stdc++", "pthread", "dl", "rt"] {
                println!("cargo:rustc-link-lib={name}");
            }
        }
    }
}
