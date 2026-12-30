# Real-time camera background removal without a green screen

Date: 2026-12-30

Question: how can Camerino remove a camera background in real time without a green screen
("sin fondo verde") on this machine's hardware — CachyOS, niri/Wayland, PipeWire, Intel
Core i5-11400H (6 cores/12 threads), Intel UHD Graphics 11th Gen and NVIDIA GeForce GTX
1650 Mobile 4 GB — while respecting its Rust/GTK4 stack, own OpenGL ES 2.0/EGL compositor,
in-process encoders, no libav/OBS dependency, and footprint budgets (≤ 10 MB release
binary, ≤ 100 MB idle GUI RAM, ≤ 15 % total CPU at 1080p60 NVENC)?

## Bottom line

**Recommended: an in-process `BackgroundRemoval` placement filter using MediaPipe Selfie
Segmentation (landscape 256×144) on ONNX Runtime's CPU execution provider, loaded
dynamically, with mask upsampling, edge-aware refinement and temporal smoothing done in
the existing GLES2 compositor.**

- **Model:** Google's **MediaPipe Selfie Segmentation, landscape variant** (256×144 input,
  Apache-2.0 model card and weights, 244 KB official TFLite). It is a per-frame model, so
  it has no temporal memory and weak hair/finger edges, but it is by far the cheapest
  option and is the model already used for video-call background blur. The square 256×256
  variant is an alternative when the camera aspect is not 16:9.
- **Runtime:** **ONNX Runtime CPU EP** via the Arch/CachyOS `onnxruntime-cpu` package
  (MIT; 1.32.0-2, 8.14 MiB download / 29.93 MiB installed), loaded at runtime from Rust
  with `ort`'s `load-dynamic` feature (`dlopen` + `libloading`), or with a small C shim
  like Camerino's existing C modules. No CUDA, no TensorRT, no Vulkan runtime, no kernel
  module are required for this primary path. CPU inference on this exact machine measured
  **0.82 ms at 4 threads / 1.35 ms at 1 thread** for the 256×144 landscape model (model
  call only; see below).
  **Update (same day):** `cudnn` 9.29 and `onnxruntime-opt-cuda` 1.32 are now installed on
  this machine alongside the CUDA 13.5.1 toolkit. A direct C++ probe against the system
  `/usr/lib/libonnxruntime.so` confirmed CUDA EP works on the GTX 1650 and measured
  **CPU 4t 1.17 ms vs CUDA 0.87 ms** for the landscape MediaPipe model (negligible
  difference), but **CPU 4t 17.1 ms vs CUDA 7.7 ms for MODNet 160×256** and **134 ms vs
  31.1 ms for MODNet 512×512**. The CPU EP remains the simplest primary choice for
  MediaPipe; the now-installed CUDA EP makes MODNet at higher resolution a much more
  attractive quality fallback (~31 ms per call), subject to VRAM/budget checks.
- **Integration:** add a `VideoFilterConfig::BackgroundRemoval` variant to the per-placement
  filter chain (`crates/camerino-model/src/config.rs`, applied in
  `crates/camerino-engine/src/render.rs`) and add a mask-sampling mode to the existing GLES2
  filter shader (`crates/camerino-render/src/gl_compositor.c`). Run inference on a worker
  thread from a downscaled copy of camera frames; upload the mask as an R8/RED texture;
  multiply source alpha by the mask (premultiplied), so lower placements and the existing
  backdrop show through exactly like Chroma Key. Upsample the 16:9 low-resolution mask in
  the shader, optionally guided by source luma, and keep a ping-pong mask texture for
  temporal EMA.
- **Footprint:** the ORT library and model files stay outside the binary; the release binary
  should stay near the current 7.1 MiB (verify with a prototype; `ort` + `load-dynamic` is
  small). Lazy-load ORT and the model only when a placement enables the filter, share one
  session, reuse buffers and disable ORT worker-thread spinning. The 100 MB PSS budget has
  only ~30 MB of headroom over the current ~70 MB, so PSS must be measured in Camerino
  before committing to MODNet or a large runtime.
- **Second-best fallback (quality):** **MODNet** (Apache-2.0, 25.9 MB fp32 ONNX) at
  160×256 or 192×256 (dimensions must be multiples of 32), run at 10–15 Hz with mask
  caching and shader temporal smoothing. It keeps hair strands and separate fingers much
  better. On CPU it measured 15–23 ms per call at 6 threads at low resolution and 107 ms at
  512×512; with the now-installed CUDA EP it measured **7.7 ms at 160×256 and 31.1 ms at
  512×512** (model call only), so 512×512 at ~30 Hz or 160×256 every frame become viable.
  Its 25.9 MB of weights, activations and the CUDA context make the 100 MB PSS budget and
  shared VRAM the remaining risks.
  **PP-HumanSegV2-Lite portrait** (Apache-2.0, 5.4 MB, 256×144, ONNX conversion needed) is a
  lighter segmentation fallback, but still loses raised hands and has only faintly better
  body solidity than MediaPipe in the published CPU comparison.
- **Architectural fallback:** if in-process ORT breaks the RAM/binary budgets or risks the
  render loop, use a small **Rust sidecar** with the same model/runtime that publishes a
  **PipeWire `Video/Source` virtual camera** (`media.role=Camera`). Camerino already lists
  any PipeWire `Video/Source` node (including virtual cameras) and captures it by node
  id/name, so no `v4l2loopback` kernel module is required for Camerino. The sidecar outputs
  opaque composited video (Camerino's camera path marks frames opaque), so per-scene alpha
  and scene backgrounds are lost; `v4l2loopback` is only needed if other apps must also see
  the virtual camera. Stopgap today: OBS + `obs-backgroundremoval` (AUR, GPL-3.0) +
  `v4l2loopback`, which is heavy and GPL-licensed.
- **Reject for Camerino's core:** RVM (best temporal matting, but GPL-3.0), YOLO
  segmentation (AGPL-3.0 and coarse hard edges), RMBG-1.4/2.0 (non-commercial licences and
  up to ~1 GB weights), BiRefNet (445 MB full / 178 MB lite, seconds per frame on CPU),
  U²-Net (too slow on CPU), SAM/SAM2 (promptable, not zero-config person segmentation),
  TensorRT (not installed; AUR only, GPU/driver-specific engines, no Tensor Cores on the
  GTX 1650, no practical win for these tiny/medium models), and OpenVINO's Intel GPU plugin
  for this 16-EU UHD iGPU (needs ~500 MiB of OpenCL packages and is unlikely to beat the
  CPU on a tiny dispatch-bound model). **CUDA EP is no longer rejected on install cost**:
  CUDA 13.5.1, cuDNN 9.29 and `onnxruntime-opt-cuda` 1.32 are installed here; measured
  results (below) show no meaningful win for MediaPipe but a real 4× win for MODNet, so it
  is the preferred execution provider if MODNet is adopted as the quality tier.
- **Prototype first:** (1) load the Arch `libonnxruntime.so` 1.32 through `ort`
  `load-dynamic` (crate 2.0.0-rc.15 targets ORT 1.31; verify API compatibility or use a
  small C API shim); (2) measure binary growth, PSS (`smaps_rollup`) and total CPU during
  1080p60 NVENC recording with the filter on; (3) verify camera buffer delivery (CPU SHM
  vs DMA-BUF) so inference never needs a GPU readback; (4) compare MediaPipe vs MODNet on
  the actual webcam for hair/hands/busy backgrounds; (5) only if CPU headroom fails,
  experiment with ncnn Vulkan or an OpenVINO iGPU sidecar.

## Machine and Camerino constraints (verified on this machine)

Verified on 2026-12-30 with `lscpu`, `nvidia-smi`, `vulkaninfo`, `pacman`, `lsmod` and the
repository files; external cross-checks are linked where relevant.

| Component | Verified state | Why it matters |
|---|---|---|
| CPU | Intel Core i5-11400H, Tiger Lake-H, 6 cores / 12 threads, 30 GiB RAM; `/proc/cpuinfo` and `lscpu` expose **AVX2 and AVX-512** (`avx512f`, `avx512dq`, `avx512bw`, `avx512vl`, `avx512_vnni`, etc.); Intel ARK also lists AVX-512 for this SKU | ONNX Runtime's MLAS CPU kernels dispatch to AVX-512 at runtime ([MLAS README](https://github.com/microsoft/onnxruntime/blob/main/onnxruntime/core/mlas/README.md)); six fast cores make small-model CPU inference viable without a GPU |
| Intel iGPU | Intel UHD Graphics for 11th Gen Intel Processors, **16 execution units**, OpenCL 3.0, Vulkan Intel ICD installed; `intel-compute-runtime` and OpenVINO are **not installed** | OpenVINO GPU plugin is OpenCL-based ([OpenVINO GPU docs](https://docs.openvino.ai/2026/openvino-workflow/running-inference/inference-devices-and-modes/gpu-device.html)); 16 EUs is far smaller than the Iris Xe used in published OpenVINO benchmarks |
| NVIDIA GPU | NVIDIA GeForce GTX 1650 Mobile, 4 GB (4096 MiB), compute capability 7.5 (TU117), ~386–846 MiB VRAM in use at idle samples; Vulkan NVIDIA ICD installed; `cuda` 13.5.1 toolkit (5.95 GiB), `cudnn` 9.29 and `onnxruntime-opt-cuda` 1.32 **are installed** (tested 2026-12-30) | Turing 7.5 is still supported by CUDA 13 ([CUDA 13 release notes](https://docs.nvidia.com/cuda/archive/13.0.0/cuda-toolkit-release-notes/index.html)), but TU117 has **no Tensor Cores** ([Tom's Hardware TU117 review](https://www.tomshardware.com/reviews/geforce-gtx-1650-turing-gpu,6096.html)); it has dedicated FP16 units at 2× FP32 rate ([Tom's Hardware](https://www.tomshardware.com/reviews/geforce-gtx-1650-turing-gpu,6096.html)). 4 GB VRAM is shared with EGL composition and NVENC |
| OS / compositor | CachyOS (Arch-based), niri/Wayland, PipeWire 1.6.12, Mesa 26.3.3, NVIDIA 620.85.02; `v4l2loopback` not installed or loaded | PipeWire virtual cameras need only a PipeWire node; `v4l2loopback` adds a DKMS kernel module and rebuild risk on CachyOS kernels |
| Camerino budgets | Release binary ~7.1 MiB; idle GUI ~70 MB PSS; 1080p60 NVENC recording with static scene ~7 % total CPU on the 12-thread CPU | Budgets are ≤ 10 MB binary, ≤ 100 MB idle GUI RAM, ≤ 15 % total CPU ([README](../../README.md), [ui-toolkit research](ui-toolkit-alternatives.md)) |
| Camerino rendering | Own OpenGL ES 2.0/EGL compositor on the NVIDIA render node, C shim `crates/camerino-render/src/gl_compositor.c`; no compute shaders; per-placement filters `ColorCorrection`, `ChromaKey`, `Blur` in `crates/camerino-model/src/config.rs`, applied through `with_filtered_source` in `crates/camerino-engine/src/render.rs` | Background removal should enter the existing filter chain as an alpha mask and reuse the GLES2 filter shader/targets rather than add wgpu/Vulkan/compute |
| Camerino capture | Cameras are PipeWire `Video/Source` nodes; `crates/camerino-capture/src/pw_capture.c` explicitly includes "other Video/Source nodes (virtual cameras etc.)"; frames arrive either as CPU SHM/MJPEG (already copied/decoded to RGBA in Rust) or DMA-BUF; capture sources are drawn opaque | In-process inference can read CPU camera frames without GPU readback when the camera delivers SHM/MJPEG; a sidecar PipeWire camera is directly selectable without `v4l2loopback`; camera alpha is ignored unless the engine is changed |

## Candidate models

All licences below are as stated by the upstream repository/model card or Hugging Face model
metadata; this is not legal advice. "Temporal" means the model has memory across frames;
"per-frame" models will flicker without temporal filtering around them.

### Table 1 — Viable or commonly suggested real-time candidates

| Model | Licence | Input / output / temporal | Size / weights / formats | Quality and caveats | Verdict for this machine |
|---|---|---|---|---|---|
| **MediaPipe Selfie Segmentation** (general 256×256 and landscape 144×256) | **Apache-2.0** (model card; weights) | Per-frame; RGB [0,1]; output 256×256 or 144×256 mask in [0,1] | 249 KB general / 244 KB landscape TFLite; official `.tflite`; community ONNX 462,352 B (square) / 449,893 B (landscape) | MobileNetV3-like with custom decoder; fast on laptop CPU via XNNPACK; model card: multiple similar-scale people may be included, thin features like fingers may be missed, "may not provide pixel perfect masks"; survey observed busy backgrounds leaking as solid patches and blocky hands; good for blur | **Primary recommendation**: smallest/fastest; CPU cost negligible; needs shader feather/temporal EMA; edges coarse |
| **PP-HumanSeg / PP-HumanSegV2** (portrait and general) | **Apache-2.0** (PaddleSeg) | Per-frame; portrait V2-Lite 256×144; general V2-Lite/Mobile 192×192; output probability/argmax | Portrait V2-Lite 5.4 MB, 96.63 mIoU on PP-HumanSeg-14K; general V2-Lite 92.52 mIoU (12.2 MB converted ONNX), V2-Mobile 93.13 mIoU (~30.2 MB ONNX); official Paddle inference models; no official ONNX (Paddle2ONNX / community conversions) | Official latency on Snapdragon 855 single-thread PaddleLite 15.86 ms; survey on i7-13620H (Paddle runtime): 26–27 FPS, 32–34 ms, clean but faint background stripes, raised hand blurred/lost; bigger input than trained shape made masks worse in survey | **Lightweight alternative** if MediaPipe quality is insufficient and MODNet is too heavy; portrait model is close-up single-person; conversion needed |
| **MODNet** | **Apache-2.0** (code, models, demos) | Per-frame single-image matting; dynamic H×W multiples of 32; official script targets `ref_size = 512` (resize + round to 32) | 6.487 M params / 25.0 MB checkpoint (RVM paper Table 4); 25.9 MB fp32 ONNX; 6.6 MB uint8 quantized; ONNX export code in official repo + community ONNX | Soft alpha matting, keeps loose hair and separate fingers (best matte among permissive small models in survey); at 256 input still kept fingers but less detail than 512; paper 67 FPS / 14.9 ms at 512×512 on GTX 1080 Ti; survey CPU: ~20 FPS at 256 input, ~6 FPS at 512 | **Second-best quality fallback**; run low-res (160×256/192×256), throttle to 10–15 Hz, smooth in shader; watch RAM/CPU |
| **RVM (Robust Video Matting)** | **GPL-3.0** (repo/weights; README states code re-released under GPL-3.0) | Video-native: recurrent ConvGRU state (`r1i`…`r4i` recycled); arbitrary input; `downsample_ratio` chosen so downsampled input is 256–512 (HD 0.25, 4K 0.125) | MobileNetV3: 3.749 M params / 14.5 MB (paper Table 8); official ONNX fp32 15.0 MB, fp16 7.5 MB (opset 12); ResNet50 26.89 M / 102.9 MB, ONNX 107.5 MB | Best soft edges and temporal stability in survey; keeps hair/fingers; README speed on RTX 2060 Super FP16 HD 134 FPS / 4K 108 FPS (Tensor throughput only) | **Technically excellent but licence-blocked** for Camerino's MIT core; do not embed in the shipped app |
| **U²-Net / U2NetP** | **Apache-2.0** | Per-frame salient-object segmentation; 320×320 recommended | u2net 176.3 MB; u2netp 4.7 MB; `u2net_human_seg` checkpoint; ONNX via rembg releases | README notes human-seg model "won't give hair-level accuracy"; survey U²-Net: clean smooth outline, little hair detail, ~518–523 ms (1.9 FPS) on i7-13620H; our U2NetP run: 98.5 ms at 6 threads (10 FPS) | Too slow/blocky; skip |
| **SINet** (lightweight bonus) | **MIT** (clovaai/ext_portrait_segmentation) | Per-frame portrait segmentation; 224×224 | ~415 KB checkpoint, 91.9 K params (Qualcomm AI Hub card); no official ONNX in original repo | Survey: 35–37 ms / 22.7–24.3 FPS on i7-13620H; edges a little soft | Possible tiny third option; needs export/prototype |

Additional lightweight observations from the same survey: MediaPipe Selfie **Multiclass**
(16.4 MB, 6 classes) was 133/116 ms (7.2 FPS) on the laptop CPU and not real time; SlimNet
(1.5 MB, MIT, 512×512 LiteRT) reached 41–45 FPS on the synthetic clip but dropped to
15–16 FPS on webcam with holes/flicker; ncnn ERDNet was fast (47 FPS) but its model licence
is unclear. Avoid the latter for licensing; the former two are not competitive for live
video on this CPU.

### Table 2 — Heavy, plate-based, or licence-blocked candidates

| Model | Licence | Input / temporal | Size / weights / formats | Quality and caveats | Verdict |
|---|---|---|---|---|---|
| **BackgroundMattingV2** | **MIT** (commercial use permitted) | Requires a separate background image (`bgr`) plus frame; arbitrary resolution; per-frame (no recurrent memory); backbone operates at 0.25 scale (HD) / 0.125 (4K) with patch refinement | MobileNetV2/ResNet50/ResNet101; pre-exported ONNX MobileNetV2 HD/4K 20.0 MB each (README says ONNX is much slower than PyTorch/TorchScript); TorchScript MobileNetV2 FP16 10.4 MB | Paper: HD 60 FPS ResNet50 / 100.6 FPS MobileNetV2, 4K 30 FPS on RTX 2080 Ti; high-res hair detail with refinement; requires capturing an empty background plate | Not zero-setup: fails for a moving laptop camera/room changes; CPU too slow; skip unless adding a "capture clean plate" feature |
| **YOLO segmentation** (YOLO11-seg / YOLO26n-seg / YOLOv8n-seg) | **AGPL-3.0** or paid Ultralytics Enterprise licence (weights and code) | Per-frame instance segmentation; default 640×640 (320 also works); COCO 80 classes including person | YOLO11n-seg 2.9 M params (~10 B FLOPs); ONNX/TFLite/OpenVINO/NCNN export supported | Hard mask edges cut hair; can separate multiple people (keep largest box); survey: YOLO11n-seg at 640 47.7 ms / 18.4 FPS, YOLO26n-seg at 320 35/25 ms and 22.9 FPS video | **Reject**: AGPL-3.0 is incompatible with Camerino's MIT distribution; edges are not matting; extra cost |
| **BiRefNet** (standard, lite, portrait) | **MIT** (code and weights; author asserts commercial use under MIT, not legal advice) | Per-frame; 1024×1024 default; image-oriented dichotomous segmentation | Full `model.safetensors` 444.5 MB (Swin-L), lite 177.6 MB (Swin-T), portrait 884.9 MB; official ONNX release v1 and conversion notebooks | Best still-image edge quality; survey CPU 9–23 s/frame (0.1 FPS); 4090 FP16 57.7 ms / 17 FPS at 1024×1024 with 3.45 GB VRAM; V100 FP16 152 ms; ONNX SwinL ~165 ms / SwinT ~93.8 ms on A100; segments main foreground objects, not only people (kept a laptop in survey) | **Reject for live**: far too heavy for 4 GB shared VRAM and CPU; useful only offline |
| **RMBG-1.4 / RMBG-2.0** (BRIA) | **Non-commercial**: RMBG-1.4 `bria-rmbg-1.4` source-available non-commercial, commercial agreement required; RMBG-2.0 `bria-rmbg-2.0` CC BY-NC 4.0, gated, non-commercial only | Image-oriented, per-frame; RMBG-1.4 card sets 1024×1024; RMBG-2.0 uses BiRefNet architecture and is run at 1024×1024 (rembg README) | RMBG-1.4: model.pth 176.7 MB, ONNX fp32 176.2 MB, fp16 88.2 MB, int8 44.4 MB; RMBG-2.0: safetensors 884.9 MB, ONNX fp32 1.02 GB, fp16 513.6 MB, int8 366.1 MB | Good still-image background removal, not designed for temporal stability; huge for live use; BiRefNet-based models took seconds per frame on CPU in the survey | **Reject**: non-commercial licence and size; not shippable in an MIT project for commercial use |
| **SAM / SAM2** (Meta) | **Apache-2.0** (SAM and SAM2 checkpoints/code; SAM2 README) | Promptable segmentation (points/boxes/masks); SAM2 has video predictor with streaming memory, but needs prompts/initialisation per object; not a semantic "person" segmenter | SAM: ViT-B/L/H checkpoints, only mask decoder has official ONNX export; SAM2.1: tiny 38.9 M / base+ 80.8 M / large 224.4 M params; A100 table 91.2 / 64.1 / 39.5 FPS | Very general/accurate with prompts, but automatic mask generation produces many masks; no person class; heavy transformer encoder; 4 GB VRAM limits; requires a clock/selection/prompting workflow | **Reject** for simple zero-click background removal; overkill and not real-time on this machine |

**Temporal stability summary.** RVM is the only candidate here with an explicit recurrent
temporal memory (ConvGRU) for frame-to-frame matting; all others (MediaPipe, PP-HumanSeg,
MODNet, U²-Net, SINet, YOLO, BiRefNet, RMBG, SAM/SAM2) process frames independently.
MODNet's paper proposes an optional optical-flow-based OFD step for video flicker. For any
per-frame model, temporal stability and edge refinement must be added around the model.

**Multi-person behaviour.** MediaPipe, PP-HumanSeg, MODNet and RVM model all prominent
people as one foreground mask (they do not give each person a separate alpha); YOLO
instance segmentation is the only one in the survey that separates people, but its licence
and hard edges disqualify it. The MediaPipe model card explicitly lists "multiple people
across different scales" and people farther than ~4 m as out of scope; it may include
several people of similar scale.

## Inference runtimes on this machine

Package sizes below were read from the local CachyOS/Arch package database on 2026-12-30
(`pacman -Si`); versions and package pages are linked. "Installed size" is the package
manager's figure, not RAM use.

### Table 3 — Runtimes compared

| Runtime | Arch/CachyOS availability and footprint | Hardware path on this machine | Rust/FFI fit and binary impact | Verdict |
|---|---|---|---|---|
| **ONNX Runtime CPU EP** | `extra/onnxruntime-cpu` 1.32.0-2, MIT, download 8.14 MiB, installed 29.93 MiB; depends on protobuf/glibc/libstdc++ ([Arch package](https://archlinux.org/packages/extra/x86_64/onnxruntime-cpu/)). Note: `onnxruntime-opt-cuda` (now installed) already ships `/usr/lib/libonnxruntime.so` 1.32 with the same CPU EP (AVX2 build) and was used by the local probe; `onnxruntime-cpu` and `onnxruntime-opt-cuda` both provide the same `libonnxruntime.so` soname, so install only one | CPU only; MLAS runtime CPUID dispatch includes AVX2/AVX-512 kernels ([MLAS README](https://github.com/microsoft/onnxruntime/blob/main/onnxruntime/core/mlas/README.md)); this CPU exposes AVX-512 | `ort` crate 2.0.0-rc.15 (MIT OR Apache-2.0) supports `load-dynamic`: `dlopen` `libonnxruntime.so` via `libloading`, configured with `ort::init_from()` / `ORT_DYLIB_PATH`; default `download-binaries` feature must be disabled so builds do not fetch binaries ([ort linking docs](https://ort.pyke.io/setup/linking), [features](https://ort.pyke.io/setup/cargo-features)) | **Recommended** for MediaPipe/PP/MODNet; no CUDA/Vulkan needed, small dynamic dependency. The system 1.32 C/C++ API is verified working (probe); still verify `ort` 2.0-rc.15 (built for ORT 1.31 per crate metadata) against ORT 1.32 or use a tiny C API shim (`dlopen`/C API, same pattern as Camerino's C shims) |
| **ONNX Runtime CUDA EP** | **Installed now**: `extra/onnxruntime-opt-cuda` 1.32.0-2 (CUDA + AVX2 build), installed 657.74 MiB, depends on `cudnn` 9.29.0.40-1.1 (823.22 MiB, installed), `cudnn-frontend`, `nccl`, `onednn`; `cuda` 13.5.1 (5.95 GiB, installed) ([onnxruntime-opt-cuda](https://archlinux.org/packages/extra/x86_64/onnxruntime-opt-cuda/), [cuda](https://archlinux.org/packages/extra/x86_64/cuda/), [cudnn](https://archlinux.org/packages/extra/x86_64/cudnn/)) | GTX 1650 (CC 7.5) is supported by CUDA 13; **no Tensor Cores**, 4 GB VRAM shared with EGL composition/NVENC; CUDA EP requirements CUDA 13 + cuDNN 9 ([ORT CUDA EP docs](https://onnxruntime.ai/docs/execution-providers/CUDA-ExecutionProvider.html)). Verified working on this machine with a C++ probe (`libonnxruntime.so` 1.32 + `libonnxruntime_providers_cuda.so`) | Dynamically loadable; **no extra install cost now**. CUDA context/session adds VRAM and host memory, risking the 100 MB PSS budget and competing with EGL/NVENC. Measured: MediaPipe landscape CPU 4t 1.17 ms vs CUDA 0.87 ms (no practical gain); MODNet 160×256 CPU 4t 17.1 ms vs CUDA 7.7 ms, MODNet 512×512 134 ms vs 31.1 ms (4× gain) | **Primary provider only if MODNet is chosen**; for MediaPipe keep CPU EP (fewer resources, already < 1 ms). Otherwise a useful quality-tier experiment |
| **ONNX Runtime TensorRT EP / TensorRT direct** | TensorRT is **not in official repos**; AUR `tensorrt` 11.5.0.63-1 and `onnxruntime-provider-tensorrt-cuda13` 1.29.0-7 ([AUR tensorrt](https://aur.archlinux.org/packages/tensorrt/)) | TensorRT can use FP16 even without Tensor Cores, but gains are small on these tiny convs; GTX 1650 has no Tensor Cores; engine compilation is GPU/driver/version specific | Huge SDK plus CUDA; engine files per GPU; ORT TensorRT EP [docs](https://onnxruntime.ai/docs/execution-providers/TensorRT-ExecutionProvider.html) | **Reject** for initial implementation; high build/distribution complexity, little benefit |
| **OpenVINO** (standalone CPU + Intel GPU plugin) | `extra/openvino` 26.5.1-1, Apache-2.0 + LicenseRef-custom, installed 123.60 MiB; `openvino-intel-gpu-plugin` installed 35.74 MiB; deps `intel-compute-runtime` 120.35 MiB + `intel-graphics-compiler` 222.56 MiB (~500 MiB installed for GPU path) ([openvino](https://archlinux.org/packages/extra/x86_64/openvino/), [GPU plugin](https://archlinux.org/packages/extra/x86_64/openvino-intel-gpu-plugin/), [compute runtime](https://archlinux.org/packages/extra/x86_64/intel-compute-runtime/)) | CPU plugin supports 6th–14th Gen Core; GPU plugin is OpenCL-based and lists Intel UHD Graphics as supported ([system requirements](https://docs.openvino.ai/2026/about-openvino/release-notes-openvino/system-requirements.html), [GPU device](https://docs.openvino.ai/2026/openvino-workflow/running-inference/inference-devices-and-modes/gpu-device.html)); this machine's UHD has only 16 EUs; `intel-compute-runtime` is not installed | Official OpenVINO C API (`openvino_c`) and Intel `openvino-rs` crate 0.11.2 Apache-2.0, but openvino-rs uses bindgen/libclang and has had upstream C ABI breakage ([openvino-rs](https://github.com/intel/openvino-rs), [C API docs](https://docs.openvino.ai/2026/openvino-workflow/running-inference.html)); can also call C API through a shim | **Optional experiment only**: CPU ORT is already fast and 30 MiB vs ≥124 MiB; iGPU path adds ~500 MiB and is unlikely to beat CPU for a 100 K-param model on 16 EUs; Arch is not in OpenVINO's documented OS list, though an Arch package exists |
| **ncnn** | `extra/ncnn` 20261020-5, BSD-3-Clause, download 5.38 MiB, installed 18.31 MiB; depends glslang + vulkan-icd-loader ([package](https://archlinux.org/packages/extra/x86_64/ncnn/)) | CPU and Vulkan GPU; Vulkan ICDs for both NVIDIA and Intel are already installed (`vulkaninfo` shows NVIDIA GTX 1650 and Intel GPU); model conversion via `pnnx`/ONNX tools ([README](https://github.com/Tencent/ncnn)) | C++ with C API; Rust via C shim/FFI; no official Rust crate | **Secondary experiment** if CPU budget fails; conversion/op support for MediaPipe/PP/MODNet needs a prototype; Vulkan may contend with compositor GPU |
| **TFLite / XNNPACK / MediaPipe native** | No `tflite`, `tensorflow-lite` or `mediapipe` package in official repos; AUR has old `libtensorflow-lite` 2.4.0-1, `python-tflite-runtime`, `python-mediapipe` variants ([libtensorflow-lite AUR](https://aur.archlinux.org/packages/libtensorflow-lite/), [python-mediapipe AUR](https://aur.archlinux.org/packages/python-mediapipe/)) | XNNPACK is highly optimized CPU (x86 up to AVX512) and powers MediaPipe TFLite ([XNNPACK README](https://github.com/google/XNNPACK)); MediaPipe model card says XNNPack TFLite backend runs on laptop CPU | Building MediaPipe C++ Tasks needs Bazel/large toolchain; Python sidecar adds interpreter/RAM; no clean dynamic Rust FFI | **Avoid as runtime**: use official `.tflite` weights converted to ONNX/OpenVINO with a pinned recipe (community `omarchy-onnx-models` documents bytes/checksums and equivalence checks) |
| **tract** (pure Rust) | crates.io `tract` 0.23.12, MIT/Apache-2.0; ONNX and NNEF loaders, legacy TFLite import; CPU default, optional CUDA/Metal runtimes; NNEF/`tract-OPL` ship-tiny workflow ([README](https://github.com/sonos/tract)) | CPU; optional CUDA would require CUDA stack; benchmark page tracks relative trends, not our models | Pure Rust, no FFI/system library; static linking increases binary size (must measure against 10 MB budget); `tract` supports TFLite legacy import and ONNX | **Worth a side-by-side prototype** if avoiding a system ORT dependency matters; no direct benchmark for MediaPipe/MODNet/PP on this machine yet; binary size and op coverage must be verified |
| **candle** | crates.io `candle-core` 0.11.1, MIT/Apache-2.0 ([repo](https://github.com/huggingface/candle)) | CPU/CUDA/Metal backends; no ONNX loader | Pure Rust, but models must be ported/reimplemented; CUDA requires CUDA stack | **Not first choice** for pretrained ONNX models; useful only if a custom tiny model is trained |
| **wgpu** | crates.io `wgpu` 31.0.1, MIT/Apache-2.0 | Vulkan/GLES compute on GTX 1650 or Intel UHD; would need custom WGSL kernels | Adds wgpu/Vulkan stack, duplicate GPU context, compute shader work; ADR 0004 rejected wgpu/Vulkan for the compositor due to weight | **Reject** for first implementation; contradicts the lightweight GLES2 design |

**Dynamic/FFI summary.** ONNX Runtime is the only candidate with both a system package in
CachyOS/Arch's official repositories and a mature Rust crate that can `dlopen` the library
(`ort` with `load-dynamic`). That keeps `camerino`'s binary close to its current 7.1 MiB and
lets the system package manager supply security updates to ORT. OpenVINO and ncnn can also
be dynamically loaded through their C APIs (OpenVINO ships `libopenvino.so` + `openvino_c`;
see [local distribution libraries](https://docs.openvino.ai/2026/openvino-workflow/deployment-locally/local-distribution-libraries.html)), but both add larger package graphs and Python-free FFI/shim work. `tract` is the main "no system library" alternative, at the cost of static binary growth and unverified performance.

**CUDA EP on the GTX 1650 — now installed and measured.** On 2026-12-30 this machine got
`cudnn` 9.29 and `onnxruntime-opt-cuda` 1.32 alongside the already-installed `cuda` 13.5.1
toolkit, so the CUDA EP is available with no additional install. The GTX 1650 Mobile is a
TU117 Turing part with no Tensor Cores, 4 GB VRAM, and ~3.1 TFLOPS FP32
([TechPowerUp](https://www.techpowerup.com/gpu-specs/geforce-gtx-1650-mobile.c3633));
CUDA 13 supports compute capability 7.5 (Turing) but removes pre-Turing architectures
([CUDA 13 release notes](https://docs.nvidia.com/cuda/archive/13.0.0/cuda-toolkit-release-notes/index.html)).
A local C++ probe against the system `libonnxruntime.so` (see the measurement table below)
shows the CUDA EP does work but moves MediaPipe landscape only from **1.17 ms (CPU 4t) to
0.87 ms (CUDA)** — both far below a frame budget — while for MODNet it moves **17.1 ms to
7.7 ms** at 160×256 and **134 ms to 31.1 ms** at 512×512. This matches the published
OpenVINO finding that tiny-model inference is dispatch-bound rather than FLOP-bound: on an
Iris Xe iGPU and an RTX 3060 Laptop, MediaPipe 256×144 took 3.56 ms and 1.92 ms while CPU
took 3.41 ms, and INT8 did not help because "the time is dominated by dispatching the
kernels rather than running them"
([Condados benchmark](https://condados.ai/blog/obs-computer-vision-plugin-openvino)).
So CUDA is not justified for the primary MediaPipe path, but it is worthwhile if MODNet
512×512 becomes the quality tier; the remaining question is whether the CUDA context and
session memory fit the PSS budget and coexist with EGL composition/NVENC, and whether the
CUDA path's per-frame host↔device copies add latency when fed real camera frames (the probe
included input/output copies inside `Run`). TensorRT remains not installed (AUR only,
GPU/driver-specific engines) and has no Tensor Cores to exploit here.

## Performance evidence

### Cited measurements (facts, with methodology)

**Laptop CPU comparison — arXiv 2611.14558 (Nov 2026).** "Selecting Person Segmentation
Models for Real-Time Video Call Backgrounds on the CPU" ran 20 setups on one laptop:
Intel Core i7-13620H, 16 GB RAM, Windows 11, **CPU only**, Python 3.10, 640×480 input,
75-frame test clip + USB webcam; runtimes: ONNX Runtime 1.23.2, PaddlePaddle 3.3.1,
MediaPipe 1.0.1, PyTorch 2.14.1, TensorFlow 2.11, ncnn 1.0.20260526, LiteRT 2.2.0.
Whole-pipeline FPS and model-call milliseconds ([paper](https://arxiv.org/abs/2611.14558)):

| Setup (input) | Inference ms (video / webcam) | FPS video / webcam | Notes |
|---|---:|---:|---|
| MediaPipe Selfie, landscape (256×144) | 3.6 / 6–11 | 110 / 41–63 | Fastest; sharp outline; solid background patch can leak; blocky hands |
| PP-HumanSegV2 Lite portrait (256×144) | 32–34 / — | 26–27 / — | Cleaner than v1, faint background stripes, raised hand blurred/lost |
| MODNet (input 256, short side) | 40–43 / — | 19.6–20.5 / — | One of the best mattes; keeps hair and separate fingers |
| MODNet (input 512) | 161–166 / — | 5.6–5.8 / — | Better detail, too slow on CPU |
| RVM MobileNetV3 (`downsample_ratio` 0.4) | 25–29 / — | 25.3–29.3 / — | Steady, soft edges, GPL-3.0 |
| RVM MobileNetV3 (`downsample_ratio` 0.8) | 88 / — | 9.9–10.1 / — | Default ratio too slow on CPU |
| U²-Net human seg (320×320) | 518–523 / — | 1.9 / — | Clean/smooth, little hair detail |
| BiRefNet (with YOLO11n at 512) | 9,000–23,000 / — | 0.1 / — | Too slow for live video |
| MediaPipe Selfie Multiclass (256×256) | 133 / 116 | 7.2 / 8.3 | 6 classes; not real time |
| YOLO11n-seg (640) | 47.7 / — | 18.4 / — | Hard edges; AGPL-3.0 |
| YOLO26n-seg (320) | 35 / 25 | 22.9 / 32.1 | Bigger-person-only option; AGPL-3.0 |
| ncnn ERDNet (256×256, 4 threads) | 15.2 / 17.1–18.9 | 47.1 / 38.1–42.9 | Clean mask; model licence unclear |

The paper warns run-to-run variation up to 2× on a laptop and notes GPU runs were not
measured.

**OpenVINO benchmark — Condados (Sep 2026).** One clip, i7-12700H CPU, Intel Iris Xe iGPU,
RTX 3060 Laptop 6 GB, OpenVINO 2026.3, ONNX-community MediaPipe Selfie ONNX, 20 warmup +
500 timed calls, mean, preprocessing excluded ([article](https://condados.ai/blog/obs-computer-vision-plugin-openvino)):

| Model input | CPU FP32 | Iris Xe (GPU.0) | RTX 3060 (GPU.1, unsupported OpenCL path) |
|---|---:|---:|---:|
| MediaPipe 256×256 | 4.37 ms | 4.02 ms | 2.50 ms |
| MediaPipe 256×144 | 3.41 ms | 3.56 ms | 1.92 ms |

ONNX Runtime CPU provider on the same ONNX file took 11.57 ms; inside the C++ OBS plugin
worker the same OpenVINO CPU IR took ~1.2 ms (Python overhead dominated). The RTX column
is an unsupported OpenVINO OpenCL path; the author recommends TensorRT/ORT CUDA for NVIDIA.

**Other published measurements:** MODNet paper reports 67 FPS / 14.9 ms at 512×512 on a
GTX 1080 Ti including data loading ([paper](https://arxiv.org/abs/2011.11961)). RVM's README
reports (MobileNetV3, tensor throughput only, batch 1, HD `downsample_ratio=0.25`, 4K
0.125): RTX 3090 FP16 172/154 FPS HD/4K, RTX 2060 Super FP16 134/108 FPS, GTX 1080 Ti
FP32 104/74 FPS ([README](https://github.com/PeterL1n/RobustVideoMatting)); the paper
reports 3.749 M parameters / 14.5 MB for the MobileNetV3 model. BackgroundMattingV2 reports
HD 60 FPS (ResNet50) / 100.6 FPS (MobileNetV2) and 4K 30 FPS on an RTX 2080 Ti
([paper](https://arxiv.org/abs/2012.07810)). BiRefNet reports 1024×1024 FP16 57.7 ms on
an RTX 4090 (3.45 GB VRAM), 152 ms on V100; ONNX SwinT ~93.8 ms on A100
([README](https://github.com/ZhengPeng7/BiRefNet)). SAM2.1 tiny/base+/large report
91.2/64.1/39.5 FPS on an A100 ([SAM2 README](https://github.com/facebookresearch/sam2)).
bgmatte (Rust MediaPipe + ONNX Runtime CPU, guided filter + temporal smoothing) reports
1280×720 median 8.3 ms full (model share 3.5 ms) and 4.7 ms light (model 0.8 ms) on a
Ryzen 7 5800X3D with ORT 1.23.2, one core for the model ([bgmatte](https://crates.io/crates/bgmatte)).

### Measured on this machine for this note (2026-12-30)

Method: ONNX Runtime 1.32.0 Python wheel in a temporary venv under `/tmp`, CPU execution
provider only, `ORT_ENABLE_ALL` graph optimisation, `inter_op_num_threads=1`,
`intra_op_num_threads` as listed, random float32 inputs, 5–20 warmup calls
then 15–200 timed calls; model call time only (no preprocessing, resize, mask upload,
upsampling, shader or compositor), median reported. The CPU supports AVX-512, which ORT
MLAS may use via CPUID dispatch. These are single-run indicative measurements on a
machine also running other work, not a rigorous end-to-end Camerino benchmark.

| Model (ONNX used) | Input | 1 thread | 4 threads | 6 threads |
|---|---|---:|---:|---:|
| MediaPipe Selfie landscape (`selfie_segmentation_landscape.onnx`, 449,893 B) | 256×144 NHWC | 1.35 ms | **0.82 ms** | 0.86 ms |
| MediaPipe Selfie square (`onnx/model.onnx`, 462,352 B) | 256×256 NCHW | 2.97 ms | 1.45 ms | 1.49 ms |
| PP-HumanSegV2 Lite general (`pp-humansegv2-lite-onnx`, 12,206,048 B) | 192×192 | 5.98 ms | 2.82 ms | 2.93 ms |
| MODNet (`Xenova/modnet`, 25,888,640 B) | 160×256 (multiples of 32) | 49.9 ms | — | 15.0 ms |
| MODNet | 256×256 | 82.6 ms | 26.7 ms | 23.0 ms |
| MODNet | 512×512 | 345.8 ms | 129.3 ms | 106.9 ms |
| RVM MobileNetV3 fp32 (official, 14,975,696 B) | 640×480, ratio 0.4, cycling recurrent states | 51.2 ms | 18.4 ms | 15.8 ms |
| RVM MobileNetV3 fp32 | 640×480, ratio 0.8 | 195.2 ms | 76.7 ms | 68.8 ms |
| RVM MobileNetV3 fp32 | 1280×720, ratio 0.25 | 73.7 ms | 28.9 ms | 26.9 ms |
| U2NetP (rembg, 4,574,861 B) | 320×320 | 384.7 ms | 122.3 ms | 98.5 ms |

Notes: MODNet requires height and width divisible by 32; a 144×256 test failed inside the
network (official inference script rounds dimensions down to multiples of 32). MediaPipe
and PP-HumanSegV2-Lite are comfortably below a 33 ms frame even on one thread; MODNet at
low resolution needs multiple threads or frame skipping; RVM is fast enough on CPU but
GPL-3.0; U2NetP is not real-time. The measured MediaPipe/PP numbers are lower than the
cited i7-13620H survey because the survey used different runtimes (MediaPipe/Paddle) and
included its own pipeline, while this table is the ORT model call with 4–6 threads.

### Measured on this machine with the installed system ONNX Runtime + CUDA EP (2026-12-30)

Method: a small C++ probe linked directly against the installed `/usr/lib/libonnxruntime.so`
1.32 (`onnxruntime-opt-cuda` package), `ORT_ENABLE_ALL`, `inter_op_num_threads=1`,
`session.intra_op.allow_spinning=0`, CPU EP and CUDA EP (device 0) in the same binary;
random float32 inputs, 20 warmup calls then 100–200 timed calls; `Run()` time only
(including ORT's input upload and output download for CUDA); median reported. Models were
downloaded from Hugging Face on 2026-12-30:
- `onnx-community/mediapipe_selfie_segmentation_landscape/onnx/model.onnx` (462,338 B,
  NCHW `pixel_values` [1,3,144,256] → `alphas` [1,1,144,256]);
- `Xenova/modnet/onnx/model.onnx` (25,888,640 B, dynamic [1,3,H,W] → [1,1,H,W], H/W
  multiples of 32).

| Model / input | CPU 1 thread | CPU 4 threads | CUDA 4 threads | Session load (CPU / CUDA) |
|---|---:|---:|---:|---:|
| MediaPipe Selfie landscape 144×256 | 1.85 ms | 1.17 ms | 0.87 ms | 8–10 ms / 15–67 ms (first run cold) |
| MODNet 160×256 | 52.3 ms | 17.1 ms | **7.7 ms** | 36–45 ms / 41 ms |
| MODNet 512×512 | 362.2 ms | 134.0 ms | **31.1 ms** | 34–46 ms / 53 ms |

Notes: the installed `onnxruntime-opt-cuda` also ships an AVX2-optimized CPU build, which
may explain slightly better CPU numbers than the earlier Python-wheel run; first CUDA call
after process start was slower (1.61 ms median in an initial cold run vs 0.87 ms once GPU
clocks were warm). Only model-call time is measured: no resize, normalization, mask upload,
upsampling or compositor. MODNet at 160×256 on CUDA is ~7.7 ms (~130 calls/s), so running it
every frame or at 30 Hz is feasible; at 512×512 ~31 ms support ~30 Hz with little headroom
for overlap. `nvidia-smi` reported ~386–846 MiB VRAM in use at idle during these sessions
(fluctuates with desktop/EGL/NVENC), out of 4096 MiB.

### Estimates (clearly separated from the cited facts above)

- **GTX 1650 coverage:** no published benchmark was found for the GTX 1650, but the local
  CUDA measurements above now cover MediaPipe landscape and MODNet directly. The earlier
  throughput-based guess (MODNet 512×512 ~10–20 FPS) was conservative: measured model-call
  throughput is ~32 calls/s on CUDA, though real-frame preprocessing and compositor GPU
  contention will reduce end-to-end frame rate.
- **RVM on CUDA:** not measured here; its GPL-3.0 licence remains the blocker regardless of
  speed.
- **Intel UHD 11th Gen (16 EUs)** is much smaller than the Iris Xe in the Condados
  benchmark; for a ~100 K-parameter model, OpenCL dispatch overhead likely dominates, so
  the iGPU is unlikely to beat this CPU. Estimate: expect parity or worse, not a speedup.
- **CPU-time budget estimates** (rough: wall time × threads; actual CPU time must be
  measured): on this 12-thread CPU, 1 core ≈ 8.3 % of total CPU. At 30 masks/s:
  MediaPipe 4 threads ≈ 0.1 core ≈ 0.8 % total; PP-HumanSegV2 Lite 4 threads ≈ 0.34 core
  ≈ 2.8 % total; MODNet 6 threads at 160×256 ≈ 2.7 cores ≈ 22.5 % total (at 10 Hz ≈
  0.9 core ≈ 7.5 %); RVM at 640×480 ratio 0.4 ≈ 2.85 cores ≈ 23.7 % total. Adding to the
  current ~7 % baseline, MediaPipe/PP leave comfortable headroom under 15 %; MODNet at
  30 Hz or RVM at 30 Hz on CPU would blow the 1080p60 recording budget, so on CPU MODNet
  would need throttling to ~10 Hz and/or a sidecar. With the now-installed CUDA EP, MODNet
  moves its cost to the GPU (7.7 ms/call at 160×256, 31 ms at 512×512), freeing CPU but
  competing with the GLES2 compositor/NVENC for GPU time and VRAM; GPU-side CPU usage and
  PSS still need end-to-end measurement.
- **RAM estimates:** current idle GUI PSS is ~70 MB, leaving ~30 MB before the 100 MB cap.
  ONNX Runtime's shared library, a small session and buffers for MediaPipe/PP (0.25–12 MB
  weights) may fit this headroom if lazily loaded and buffers are reused, but this is
  unverified; MODNet (25.9 MB weights plus activations) is likely to exceed it and should
  be prototyped with `smaps_rollup` before adoption. A sidecar shifts this memory out of
  Camerino's own PSS, though not out of total system RAM.
- **Binary estimate:** `ort` with `load-dynamic` adds Rust wrapper code and libloading, not
  the ~30 MiB ORT library; the current 7.1 MiB binary has ~2.9 MiB of headroom. Expected
  to fit, but release-binary comparison is required; tract static linking is the higher
  binary-size risk.

## Integration approaches for Camerino (ranked)

### 1. In-process placement filter (recommended)

This is the only approach that feeds an alpha matte into Camerino's existing per-placement
filter/compositing pipeline and keeps scene backgrounds, Studio Mode and preview/output
consistent without an extra process.

**Configuration model.** Add a variant to `VideoFilterConfig` in
`crates/camerino-model/src/config.rs`, e.g.:

```rust
BackgroundRemoval {
    enabled: bool,
    // future: quality/model selector, feather, smoothing, mask interval
}
```

Follow the existing pattern: serde tag `background_removal`, `kind_name()`,
`is_enabled()`/`set_enabled()`, `sanitized()` clamps, round-trip/default tests. Update
`docs/CONFIGURATION.md` and `GLOSSARY.md` if a new domain term is introduced. The existing
filter vector is applied in order in `with_filtered_source` (`crates/camerino-engine/src/render.rs`),
using ping-pong scratch targets.

**Engine and inference path.** The current shader filters are pure GPU passes; background
removal needs a CPU model plus a GPU mask pass:

1. The engine owns per-placement (or per-source) state: an inference worker thread, a
   bounded latest-frame channel, a reusable input buffer and a small R8/RED mask texture
   (plus a ping-pong pair for temporal EMA).
2. Camera frames already reach the engine as CPU RGBA/BGRA for PipeWire SHM/MJPEG in
   `capture_callback_for` (`crates/camerino-engine/src/lib.rs`); if the camera delivers
   DMA-BUF, either request MemFd/SHM for a placement with background removal or read back
   from the imported texture (avoid: readback stalls). Downscale to model input (256×144
   or 160×256) immediately in the capture/worker path; do not copy a full 1080p RGBA frame
   per filter.
3. The worker runs the model (MediaPipe landscape; optional MODNet fallback), publishes
   the latest mask to the render thread without blocking capture or rendering; drop stale
   frames. Reuse all session/input/output buffers.
4. Upload the mask to an R8/RED texture (`GL_RED`/`GL_R8` are already defined/used in
   `crates/camerino-render/src/gl_compositor.c`) and run a new filter shader mode that
   samples the mask alongside the source texture. Multiply alpha and premultiply:
   `a = src.a * mask; out = vec4(src.rgb * a, a)`. This makes lower placements and
   `BackdropFilterConfig`/scene backgrounds show through, matching Chroma Key semantics.
   If the user wants blur-in-place, add a separate optional blur blend pass later; start
   with alpha transparency plus existing layers/backdrop blur.
5. Respect source orientation/crop flags: the mask is computed from the camera frame in
   the same orientation as the normalized source (flip/swizzle/crop), and sampled with
   placement UVs so crop/scale/transform stay aligned. Keep mask coordinates independent
   of placement geometry (compute once per source, not per placement, if shared).

**Shader upsample and temporal stability.** GLES2 has no compute shaders, but this is all
cheap fragment work at low resolution and placement resolution:

- Bilinear sample the low-resolution mask; use `smoothstep` for a soft threshold and a
  small separable blur or 3×3/5×5 joint bilateral/guided sample using source luma to snap
  the mask to hair/shoulder edges. Guided refinement is optional (bgmatte reports a big
  cost for a CPU guided filter; doing a few taps in the fragment shader is much cheaper,
  but measure on the GTX 1650).
- Temporal EMA: keep the previous mask in a ping-pong R8/RGBA target and blend
  `m = mix(prev, current, k)` with `k` around 0.35–0.7 at 30 fps; increase `k` when source
  luma changes strongly to avoid ghosting. This is most important for per-frame models
  (MediaPipe/MODNet/PP) and turns a flickering 30 Hz mask into a steady edge.
- Mask caching/throttling: MediaPipe every frame (cost < 1 ms at 4 threads); MODNet every
  2–3 frames (10–15 Hz) with shader EMA; never skip frames for RVM without advancing its
  recurrent state (another reason not to use RVM here). Cache the last mask when camera
  frames stop changing.

**CPU, latency and footprint consequences.** Run inference off the render thread with
2–4 ORT intra-op threads for MediaPipe/PP (4 threads measured best: 0.82 ms); disable ORT
worker-thread spinning (`session.intra_op.allow_spinning=0`) so worker threads do not
busy-wait between masks ([practical note](https://hesam.cc/blog/blurring-the-background-in-10-ms-on-the-cpu-in-plain-c)).
A latest-mask async worker adds up to one frame of mask lag (~33 ms at 30 fps), usually
acceptable; a synchronous inference on the render thread would block capture/compositing.
Lazy-load the ORT library and model only when a placement enables the filter; share one
session across placements; unload when no enabled filter remains if PSS is tight. Recheck
the tree budgets: binary ≤ 10 MB (dynamic ORT + external model file), idle PSS ≤ 100 MB
(with filter disabled, unchanged; with filter enabled, measure), CPU ≤ 15 % at 1080p60
NVENC (MediaPipe likely adds ~1 % total; MODNet must be throttled/measured).

### 2. Sidecar helper publishing a PipeWire virtual camera

If the in-process runtime/model cannot fit the RAM/binary budget or compromises the render
loop, build a small Rust helper (MIT) that does the same inference in its own process and
publishes a PipeWire video source:

- Use `pw_stream` with `PW_DIRECTION_OUTPUT` and properties `media.class=Video/Source`,
  `media.role=Camera`, `node.name`, `node.description` ([PipeWire streams](https://docs.pipewire.org/page_streams.html),
  [props](https://docs.pipewire.org/page_man_pipewire-props_7.html)); the `pipewire-vircam`
  crate (Apache-2.0) provides a ready-made Rust virtual camera node ([crate](https://crates.io/crates/pipewire-vircam)).
  A GStreamer `pipewiresink mode=provide` pipeline is another documented option
  ([example](https://www.ideasonboard.com/news/pipewire-is-the-new-v4l2loopback)).
- Camerino already enumerates PipeWire `Video/Source` nodes — `pw_capture.c` includes
  "other Video/Source nodes (virtual cameras etc.)" — and captures them through a PipeWire
  stream by node id/name. No `v4l2loopback` kernel module is needed for Camerino to use
  the helper. The helper's negotiated formats should include BGRA/BGRx/RGBA/RGBx, which
  Camerino's capture stream advertises (`crates/camerino-capture/src/pw_capture.c`).
  Camera controls (V4L2 ioctls) do not exist on the virtual node; the capture path
  uses the PipeWire node id/name rather than a V4L2 device path, so it should capture
  (verify negotiation in the prototype).
- Trade-offs: the helper outputs **opaque** composited frames; Camerino's camera capture
  path marks frames opaque, so the helper must replace/blur the background itself and
  Camerino cannot vary the background per scene/placement or use its alpha compositing.
  Adds a process, an extra PipeWire copy and latency, and total system RAM (though outside
  Camerino's GUI PSS). It preserves the main binary, idle GUI PSS and crash isolation.
- `v4l2loopback` (Arch `extra/v4l2loopback-dkms`, GPL2, 0.15.4-2; not installed here) is
  only needed when the virtual camera must be visible to non-Camerino apps (browsers,
  Zoom, OBS). It is a DKMS kernel module requiring matching kernel headers, `modprobe`,
  root/polkit, and `exclusive_caps=1` for browser/WebRTC detection
  ([v4l2loopback README](https://github.com/umlaeute/v4l2loopback)); OBS's Linux virtual
  camera is powered by it ([OBS troubleshooting](https://obsproject.com/kb/virtual-camera-troubleshooting)).
  It is not needed for the Camerino-only path. Audio is unaffected: no ALSA or PipeWire
  audio device is involved; Camerino's existing PipeWire audio path stays unchanged.

### 3. External stopgaps usable today

- **OBS Studio 33.0.3** (`extra/obs-studio`, GPL-2.0) + **obs-backgroundremoval 2.1.0**
  (AUR, GPL-3.0-or-later; currently lists MediaPipe SelfieSegmenter landscape under
  Apache-2.0 as its model) + `v4l2loopback` gives a working virtual camera today
  ([plugin README](https://github.com/occ-ai/obs-backgroundremoval), [ArchWiki OBS](https://wiki.archlinux.org/title/Open_Broadcaster_Software)).
  Costs: heavy OBS dependency tree (Qt6/CEF), GPL-3.0 plugin, another app to run, and
  kernel-module maintenance. Not a Camerino feature.
- Standalone projects such as [`linux_blur_cam`](https://github.com/TybbsTheUnfocused/linux_blur_cam)
  (Python/OpenVINO + `v4l2loopback`, MediaPipe model, reports ~1 ms inference on newer
  Intel) and [`Linux-Fake-Background-Webcam`](https://github.com/fangfufu/Linux-Fake-Background-Webcam)
  (GPL-3.0, Python/TensorFlow + `v4l2loopback`) are similar stopgaps with Python venv/RAM
  or GPL licensing; not suitable to embed in Camerino.
- Prior art worth reading: the Rust `bgmatte` crate (MIT/Apache-2.0) implements MediaPipe
  Selfie Segmenter via ORT `load-dynamic`, a guided filter and motion-weighted temporal
  smoothing on the CPU, with optional availability fallback when ORT is absent. Its
  measured 720p cost on a Ryzen 7 5800X3D (6.5–8.3 ms full, 2.9–4.7 ms light) shows the
  post-processing cost can exceed the model cost if done on CPU; Camerino should move
  upsampling/refinement/temporal work into the GLES2 shader.

## Non-ML fallbacks

- **Static background subtraction / median background plate.** Capture an empty room,
  compute per-pixel difference or a median plate, threshold and feather. No ML, but
  requires a fixed camera and an empty background; it breaks the moment the laptop moves,
  lighting changes, someone walks behind, or the user shifts. Hair and soft edges become
  halos, and shadows are misclassified. BackgroundMattingV2 is the neural refinement of
  this idea and still needs the clean plate.
- **Luma/adaptive keying.** Works only if the background is a uniform, contrasting surface
  (like a fake green screen) and is essentially the existing Chroma Key with a different
  colour space; it cannot reliably separate a person from a normal room and fails on hair
  and similar-coloured clothing. It does not meet "sin fondo verde" for arbitrary rooms.
- **Depth cameras.** None on this machine: the camera stack is `uvcvideo` and there is no
  IR/ToF/depth sensor or depth stream. Adding depth segmentation would require hardware.
- **AI-less edge matting.** Colour segmentation, GrabCut, optical flow or morphological
  matting have no person semantics, are sensitive to clothing/background colour, lose hair
  edges, and are not robust enough for a live camera without a green screen.

## Recommended prototype and measurement sequence

1. **ORT dynamic-load smoke test:** build a tiny Rust (or C) probe that loads the installed
   `libonnxruntime.so` 1.32 via `ort` 2.0.0-rc.15 `load-dynamic` (or the C API) and runs
   the MediaPipe landscape ONNX; the C++ API, CPU EP and CUDA EP against system 1.32 have
   been smoke-tested successfully (see the measurement table). Confirm `ort` crate/version
   compatibility and measure release binary delta against the 10 MB budget. If `ort`
   rejects 1.32, write a small C shim (Camerino already owns C shims).
2. **Pin the model pipeline:** keep the official Google `.tflite` checksum and convert to
   ONNX with a pinned, reproducible recipe (the `omarchy-onnx-models` repository documents
   exact source hashes, ONNX SHA-256 and equivalence checks for MediaPipe/PP/MODNet);
   ship Apache-2.0 licence/notice. Consider embedding the ~0.25 MB MediaPipe ONNX in the
   binary or storing it as a data file; MODNet's 25.9 MB must stay a data file.
3. **Implement the shader path:** add the mask filter mode, R8 mask upload, guided/feather
   upsample and temporal EMA ping-pong to `gl_compositor.c`; test alignment with crop,
   flip, swizzle, preview scaling and Studio Mode. Verify the camera delivery format
   (SHM/MJPEG vs DMA-BUF) and eliminate GPU readbacks.
4. **Measure the real budgets in Camerino:** with MediaPipe enabled on a 1080p camera at
   30/60 fps, measure `smaps_rollup` PSS (filter off/on, lazy load, unload), release binary
   size, total CPU during 1080p60 NVENC recording (currently ~7 %, budget 15 %), and
   preview/output latency. Try 1/2/4 threads and `allow_spinning=0`. Target headroom
   under 15 % and 100 MB.
5. **Quality evaluation on the real webcam:** busy background, hair, raised hands,
   multiple people, low light. If MediaPipe edges/leaks are unacceptable, prototype
   MODNet on the **CUDA EP** at 160×256 (7.7 ms) or 512×512 (31 ms) with shader EMA,
   measuring PSS, VRAM and CPU/GPU contention with EGL/NVENC; PP-HumanSegV2-Lite portrait
   (5.4 MB, ONNX via Paddle2ONNX) is a lighter third candidate.
6. **Only if CPU/RAM headroom fails:** test a Rust PipeWire sidecar (same ORT/model);
   CUDA EP on the GTX 1650 is already available for the quality tier, so no TensorRT
   install is needed (and avoid TensorRT/Tensor Cores-dependent paths on TU117).

## Open questions / verification needed

- Does the installed ONNX Runtime 1.32 shared library work with `ort` 2.0.0-rc.15 (built
  for ORT 1.31)? The C/C++ API against system 1.32 is verified (probe); if `ort` rejects
  1.32, use a small C API shim (same pattern as Camerino's existing C shims).
- What is the actual PSS/private memory and binary-size delta of `ort` + MediaPipe (and,
  for the MODNet quality tier, the CUDA EP context/session VRAM and host memory) in the
  Camerino process? Not measured here; model-call probes cannot answer this, and the CUDA
  context competes with EGL composition/NVENC.
- Which buffer type does the machine's real camera deliver through PipeWire (MemFd/SHM vs
  DMA-BUF)? If DMA-BUF only, design a CPU fallback or negotiate MemFd for masked cameras.
- How good is MediaPipe landscape vs MODNet on the user's actual camera, lighting and
  room? Published comparisons are on one Windows laptop and differ from this setup.
- Will a PipeWire sidecar node negotiate cleanly with Camerino's capture formats and
  appear in the camera list without V4L2 controls? Prototype needed if choosing sidecar.
- Are OpenVINO's Arch packages (outside its documented OS list) functional with the
  Intel GPU plugin on this Tiger Lake 16-EU UHD and OpenCL runtime? Only worth testing if
  CPU budget fails.
- Training-data/licence nuances: MODNet and PP-HumanSeg publish Apache-2.0 code/models,
  but third-party conversion notes flag that training-data terms were not independently
  confirmed (`omarchy-onnx-models` docs). Review notices before commercial distribution;
  not legal advice.

## Sources

**Hardware and platform**

- Intel ARK, Core i5-11400H (6 cores/12 threads, UHD Graphics 16 EUs, AVX2/AVX-512):
  https://ark.intel.com/content/www/us/en/ark/products/213805/intel-core-i5-11400h-processor-12m-cache-up-to-4-50-ghz.html
- Local checks (2026-12-30): `lscpu`/`/proc/cpuinfo` (AVX-512 flags), `nvidia-smi`
  (GTX 1650, 4096 MiB, CC 7.5), `vulkaninfo --summary`, `pacman -Si/-Ss/-Q`, `lsmod`.
- Tom's Hardware, "Nvidia GeForce GTX 1650 4GB Review" (TU117 lacks RT and Tensor cores;
  dedicated FP16 cores at 2× FP32; 896 CUDA cores, 4 GB):
  https://www.tomshardware.com/reviews/geforce-gtx-1650-turing-gpu,6096.html
- NVIDIA Turing GPU Architecture whitepaper:
  https://images.nvidia.com/aem-dam/en-zz/Solutions/design-visualization/technologies/turing-architecture/NVIDIA-Turing-Architecture-Whitepaper.pdf
- TechPowerUp, GeForce GTX 1650 Mobile (TU117, 4 GB GDDR6):
  https://www.techpowerup.com/gpu-specs/geforce-gtx-1650-mobile.c3633
- NVIDIA CUDA Toolkit 13.0 release notes (Turing CC 7.5 minimum; Maxwell/Pascal/Volta
  removed):
  https://docs.nvidia.com/cuda/archive/13.0.0/cuda-toolkit-release-notes/index.html
- NVIDIA CUDA GPU compute capability table:
  https://developer.nvidia.com/cuda/cuda-gpus
- Camerino repository: `README.md`, `docs/ARCHITECTURE.md`, `docs/adr/0002-rust-gtk4-external-ffmpeg.md`,
  `docs/adr/0004-own-gpu-compositor-opengl-egl-studio-mode.md`,
  `crates/camerino-model/src/config.rs`, `crates/camerino-engine/src/render.rs`,
  `crates/camerino-engine/src/lib.rs`, `crates/camerino-render/src/gl_compositor.c`,
  `crates/camerino-capture/src/pw_capture.c`, `docs/research/ui-toolkit-alternatives.md`.
- PipeWire stream/property/portal documentation:
  https://docs.pipewire.org/page_streams.html ,
  https://docs.pipewire.org/page_man_pipewire-props_7.html ,
  https://docs.pipewire.org/page_portal.html
- "PipeWire is the new v4l2loopback" (virtual cameras as PipeWire source nodes):
  https://www.ideasonboard.com/news/pipewire-is-the-new-v4l2loopback
- `pipewire-vircam` Rust crate: https://crates.io/crates/pipewire-vircam
- v4l2loopback README: https://github.com/umlaeute/v4l2loopback
- OBS Studio Linux install instructions (v4l2loopback requirement):
  https://github.com/obsproject/obs-studio/wiki/Install-Instructions
- OBS virtual camera troubleshooting:
  https://obsproject.com/kb/virtual-camera-troubleshooting
- Arch package pages:
  https://archlinux.org/packages/extra/x86_64/onnxruntime-cpu/ ,
  https://archlinux.org/packages/extra/x86_64/onnxruntime-cuda/ ,
  https://archlinux.org/packages/extra/x86_64/onnxruntime-opt-cuda/ ,
  https://archlinux.org/packages/extra/x86_64/openvino/ ,
  https://archlinux.org/packages/extra/x86_64/openvino-intel-gpu-plugin/ ,
  https://archlinux.org/packages/extra/x86_64/intel-compute-runtime/ ,
  https://archlinux.org/packages/extra/x86_64/ncnn/ ,
  https://archlinux.org/packages/extra/x86_64/cuda/ ,
  https://archlinux.org/packages/extra/x86_64/cudnn/ ,
  https://archlinux.org/packages/extra/x86_64/v4l2loopback-dkms/ ,
  https://archlinux.org/packages/extra/x86_64/obs-studio/
- AUR package pages:
  https://aur.archlinux.org/packages/obs-backgroundremoval/ ,
  https://aur.archlinux.org/packages/tensorrt/ ,
  https://aur.archlinux.org/packages/python-mediapipe/ ,
  https://aur.archlinux.org/packages/libtensorflow-lite/

**Models, model cards and licences**

- MediaPipe Selfie Segmentation model card (Apache-2.0; inputs 256×256 / 144×256;
  limitations): https://storage.googleapis.com/mediapipe-assets/Model%20Card%20MediaPipe%20Selfie%20Segmentation.pdf
- MediaPipe Image Segmenter docs:
  https://developers.google.com/edge/mediapipe/solutions/vision/image_segmenter
- MediaPipe legacy Selfie Segmentation docs:
  https://chuoling.github.io/mediapipe/solutions/selfie_segmentation.html
- Official MediaPipe model files:
  https://storage.googleapis.com/mediapipe-models/image_segmenter/selfie_segmenter/float16/1/selfie_segmenter.tflite ,
  https://storage.googleapis.com/mediapipe-models/image_segmenter/selfie_segmenter_landscape/float16/1/selfie_segmenter_landscape.tflite
- ONNX-community MediaPipe selfie conversions:
  https://huggingface.co/onnx-community/mediapipe_selfie_segmentation ,
  https://huggingface.co/onnx-community/mediapipe_selfie_segmentation_landscape
- `omarchy-onnx-models` (pinned MediaPipe/PP-HumanSeg/MODNet ONNX conversions, hashes,
  Apache notices, equivalence checks): https://github.com/rsd/omarchy-onnx-models
- MODNet repo, licence, ONNX export and pretrained models:
  https://github.com/ZHKKKe/MODNet , https://github.com/ZHKKKe/MODNet/tree/master/onnx ,
  https://huggingface.co/Xenova/modnet
- MODNet paper (AAAI 2022; 67 FPS at 512×512 on GTX 1080 Ti):
  https://arxiv.org/abs/2011.11961
- RVM repo, licence, ONNX/inference docs, speed table:
  https://github.com/PeterL1n/RobustVideoMatting ,
  https://github.com/PeterL1n/RobustVideoMatting/blob/master/documentation/inference.md ,
  https://github.com/PeterL1n/RobustVideoMatting/blob/master/LICENSE
- RVM paper: https://arxiv.org/abs/2108.11515
- BackgroundMattingV2 repo (MIT licence), model usage, ONNX release:
  https://github.com/PeterL1n/BackgroundMattingV2 ,
  https://github.com/PeterL1n/BackgroundMattingV2/blob/master/doc/model_usage.md ,
  https://github.com/PeterL1n/BackgroundMattingV2/releases/tag/v1.0.0
- BackgroundMattingV2 paper: https://arxiv.org/abs/2012.07810
- PP-HumanSeg README, models table and licence:
  https://github.com/PaddlePaddle/PaddleSeg/blob/release/2.10/contrib/PP-HumanSeg/README.md ,
  https://github.com/PaddlePaddle/PaddleSeg
- Paddle2ONNX: https://github.com/PaddlePaddle/Paddle2ONNX
- PP-HumanSegV2-Lite ONNX conversion (general model):
  https://huggingface.co/clickup/pp-humansegv2-lite-onnx
- U²-Net repo and README (u2net 176.3 MB, u2netp 4.7 MB, 320×320, hair-accuracy note):
  https://github.com/xuebinqin/U-2-Net
- rembg model list and ONNX downloads (u2net/u2netp/u2net_human_seg/BiRefNet etc.):
  https://github.com/danielgatis/rembg
- BiRefNet repo, ONNX conversion and efficiency numbers:
  https://github.com/ZhengPeng7/BiRefNet
- BiRefNet Hugging Face weights (full/lite/portrait file sizes, MIT):
  https://huggingface.co/ZhengPeng7/BiRefNet ,
  https://huggingface.co/ZhengPeng7/BiRefNet_lite ,
  https://huggingface.co/ZhengPeng7/BiRefNet-portrait
- RMBG-1.4 model card (non-commercial; 1024×1024; ONNX files):
  https://huggingface.co/briaai/RMBG-1.4
- RMBG-2.0 model page/API metadata (CC BY-NC 4.0, gated, non-commercial; ONNX 1.02 GB):
  https://huggingface.co/briaai/RMBG-2.0
- BRIA Hugging Face model licence agreement:
  https://bria.ai/bria-huggingface-model-license-agreement/
- YOLO11 docs (segmentation table, AGPL-3.0 / enterprise):
  https://docs.ultralytics.com/models/yolo11
- YOLO26 docs: https://docs.ultralytics.com/models/yolo26/
- SAM repo (Apache-2.0, ONNX decoder export):
  https://github.com/facebookresearch/segment-anything
- SAM 2 repo/paper and licence (Apache-2.0, model sizes and A100 FPS):
  https://github.com/facebookresearch/sam2 ,
  https://arxiv.org/abs/2408.00714
- SAM 2.1 tiny Hugging Face model card (Apache-2.0):
  https://huggingface.co/facebook/sam2.1-hiera-tiny
- SINet original repo (MIT) and Qualcomm AI Hub card (224×224, ~415 KB, 91.9 K params):
  https://github.com/clovaai/ext_portrait_segmentation ,
  https://huggingface.co/qualcomm/SINet
- Models comparison paper (CPU-only, i7-13620H, 20 setups):
  https://arxiv.org/abs/2611.14558
- Condados OpenVINO/MediaPipe benchmark (i7-12700H, Iris Xe, RTX 3060 Laptop):
  https://condados.ai/blog/obs-computer-vision-plugin-openvino
- bgmatte (Rust MediaPipe/ORT guided filter + temporal smoothing, benchmarks):
  https://crates.io/crates/bgmatte , https://mumcord.app/en/bgmatte
- Hesam Rasoulian, "Blurring the background in 10 ms on the CPU in plain C++"
  (MediaPipe landscape ONNX, ORT spinning-off note):
  https://hesam.cc/blog/blurring-the-background-in-10-ms-on-the-cpu-in-plain-c
- `linux_blur_cam` (OpenVINO + MediaPipe + v4l2loopback):
  https://github.com/TybbsTheUnfocused/linux_blur_cam
- Linux-Fake-Background-Webcam (GPL-3.0):
  https://github.com/fangfufu/Linux-Fake-Background-Webcam

**Runtimes**

- ONNX Runtime execution providers and CUDA/TensorRT/OpenVINO EP docs:
  https://onnxruntime.ai/docs/execution-providers/ ,
  https://onnxruntime.ai/docs/execution-providers/CUDA-ExecutionProvider.html ,
  https://onnxruntime.ai/docs/execution-providers/TensorRT-ExecutionProvider.html ,
  https://onnxruntime.ai/docs/execution-providers/OpenVINO-ExecutionProvider.html
- ONNX Runtime 1.32 release notes:
  https://github.com/microsoft/onnxruntime/releases/tag/v1.32.0
- ONNX Runtime MLAS README and ISA validation:
  https://github.com/microsoft/onnxruntime/blob/main/onnxruntime/core/mlas/README.md ,
  https://github.com/microsoft/onnxruntime/blob/main/docs/MLAS_ISA_Validation.md
- `ort` Rust crate (load-dynamic, init_from, ORT_DYLIB_PATH):
  https://crates.io/crates/ort , https://github.com/pykeio/ort ,
  https://ort.pyke.io/setup/linking , https://ort.pyke.io/setup/cargo-features
- OpenVINO system requirements, GPU device/config, C API and local distribution:
  https://docs.openvino.ai/2026/about-openvino/release-notes-openvino/system-requirements.html ,
  https://docs.openvino.ai/2026/openvino-workflow/running-inference/inference-devices-and-modes/gpu-device.html ,
  https://docs.openvino.ai/2026/get-started/install-openvino/configurations/configurations-intel-gpu.html ,
  https://docs.openvino.ai/2026/openvino-workflow/running-inference.html ,
  https://docs.openvino.ai/2026/openvino-workflow/deployment-locally/local-distribution-libraries.html
- OpenVINO Rust bindings and C ABI issue: https://github.com/intel/openvino-rs ,
  https://github.com/intel/openvino-rs/issues/167 , https://crates.io/crates/openvino
- ncnn README: https://github.com/Tencent/ncnn
- XNNPACK README: https://github.com/google/XNNPACK
- TensorFlow Lite docs: https://www.tensorflow.org/lite/
- tract README: https://github.com/sonos/tract , https://crates.io/crates/tract
- candle: https://github.com/huggingface/candle , https://crates.io/crates/candle-core
- wgpu: https://github.com/gfx-rs/wgpu , https://crates.io/crates/wgpu
