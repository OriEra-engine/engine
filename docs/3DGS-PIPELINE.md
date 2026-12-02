# 3DGS 真实场景重建管线

用手机拍的照片或视频,重建出 OriEra 能直接渲染的 3DGS(3D Gaussian Splatting)场景。

```
照片目录 / 视频 ─extract→ 帧 ─sfm→ COLMAP 工作区(相机位姿 + 稀疏点云)
                               ─train→ scene.ply(3DGS 通用 PLY)→ oriera_asset::ply::decode_splat_ply
```

| 脚本 | 作用 |
|---|---|
| `scripts/3dgs_pipeline.py` | 管线本体:`check`(环境自检)/ `extract`(视频抽帧)/ `sfm`(位姿)/ `train`(训练) |
| `scripts/3dgs_selftest.py` | 合成「办公室」测试集(带真值的照片集 + 连续环拍视频),用于端到端自测 |

## 1. 环境

实测环境(2026-11-28,Windows 11):

| 组件 | 版本 | 说明 |
|---|---|---|
| Python | 3.13.5 | venv |
| PyTorch | 2.6.0+cu124 | 须为 CUDA 版 |
| [gsplat](https://github.com/nerfstudio-project/gsplat) | 1.5.3 | 光栅化 + 致密化策略 |
| [pycolmap](https://colmap.github.io) | 4.2.1 | SfM;pip 版是 CPU SIFT |
| opencv-python-headless | 5.1.0 | 只有视频输入需要 |
| CUDA Toolkit | 12.4(nvcc 12.4.99) | 编译 gsplat 的 CUDA 扩展;须与 torch 的 CUDA 版本一致 |
| MSVC Build Tools | 19.44(VS 2022) | 提供 cl.exe |
| GPU | GTX 1650 Ti(4 GB) | |

```bash
py -3.13 -m venv 3dgs-env
3dgs-env/Scripts/pip install torch --index-url https://download.pytorch.org/whl/cu124
3dgs-env/Scripts/pip install gsplat pycolmap numpy pillow opencv-python-headless
3dgs-env/Scripts/python scripts/3dgs_pipeline.py --steps check
```

`--steps check` 逐项报告 torch/CUDA/GPU/pycolmap,并做一次 gsplat 前向+反向。

**Windows 须知**

- gsplat 首次使用要编译 CUDA 扩展(本机实测 575 秒),所以需要 CUDA Toolkit 与 MSVC Build Tools。之后的运行直接加载。
- gsplat 1.5.3(PyPI)自带的 JIT 编译在 Windows 上会失败:它把 GCC 参数 `-Wno-attributes` 无条件传给 MSVC 的 `cl`。管线会自动改用 `cl` 接受的参数编译同一份源码,并按 gsplat 预编译 wheel 的布局安装(`gsplat/csrc.<ext>.pyd`),一次性。
- 不需要事先开「x64 Native Tools 命令行」:脚本自己用 vswhere 找 MSVC、找 nvcc,经 `vcvarsall` 重启自身。
- 只测过上表这一组版本;其它 torch / CUDA / Python 组合、Linux 与 macOS 均未测。

## 2. 拍摄要点(照片或视频都适用)

- 环绕场景慢慢走,相邻画面重叠 60% 以上,最后回到起点闭合一圈;不要只朝一个方向拍。
- 避免糊片:光线不足时拿稳,不要边走边甩镜头。锁定对焦与曝光;不要用人像、夜景等计算摄影模式(会改动几何)。
- 避开白墙、玻璃、镜面、纯色地面;避开走动的人、电视屏幕、风扇等会动的东西。
- 照片 80–300 张;视频 1–3 分钟。HEIC 先导出成 JPG。

## 3. 运行

```bash
# 照片:位姿 + 训练(默认 30000 步)
python scripts/3dgs_pipeline.py --photos ./office_photos --out ./office_3dgs

# 视频:抽帧(默认每秒 2 帧)+ 顺序匹配位姿 + 训练
python scripts/3dgs_pipeline.py --video ./office.mp4 --out ./office_3dgs

# 只做位姿,或只做训练(--dataset 指向 COLMAP 工作区;用 COLMAP 程序自己跑的位姿也能接)
python scripts/3dgs_pipeline.py --photos ./office_photos --out ./office_3dgs --steps sfm
python scripts/3dgs_pipeline.py --dataset ./office_3dgs/dataset --out ./office_3dgs --steps train
```

输出目录:

| 文件 | 内容 |
|---|---|
| `photos/` | 视频抽出的帧(视频输入时) |
| `sfm_report.json` | 注册张数、稀疏点数、平均重投影误差、耗时 |
| `dataset/` | COLMAP 工作区:`images/` + `sparse/`(去畸变后的 PINHOLE 相机) |
| `scene.ply` | 训练结果,3DGS 通用布局(`x,y,z,nx,ny,nz,f_dc_0..2,f_rest_*,opacity,scale_0..2,rot_0..3`) |
| `scene_meta.json` | 高斯数、验证 PSNR/SSIM 曲线、耗时、峰值显存；`assets` 块 = `scene.ply` 的 SHA-256（RFC 0006 场景指纹的 assets 节输入） |
| `preview_*.png` | 验证机位的「照片 \| 渲染」对照 |

常用参数:

| 参数 | 默认 | 说明 |
|---|---|---|
| `--video-fps` | 2 | 视频每秒取几帧;走动快时调到 4 |
| `--max-steps` | 30000 | 训练步数;想快速看个大概用 7000 |
| `--max-splats` | 1000000 | 高斯数上限,超过即停止增密(小显存保护) |
| `--train-max-side` | 800 | 训练时图像的最长边 |
| `--world-scale` | 1.0 | SfM 坐标 → 米的换算系数。SfM 的尺度是任意的,量一段已知距离即可求出 |

`--photos` 目录只认 `.jpg/.jpeg/.png`,其它文件会被忽略。

训练会按每 8 张留 1 张做验证,并在结束时报告验证集 PSNR / SSIM。这两个数偏低(比如 PSNR < 18 dB)通常意味着重叠不够或画面太糊。

## 4. 在 OriEra 里加载

```rust
use oriera_asset::ply::decode_splat_ply;

let bytes = std::fs::read("office_3dgs/scene.ply")?;
let cloud = decode_splat_ply(&bytes)?;
println!("{} splats loaded", cloud.len());
```

用引擎自带的 CPU 渲染器看一眼:

```bash
cargo run --release -p oriera-splat --example splat_cpu -- \
    --ply office_3dgs/scene.ply --out view.bmp --size 1280x720 --max-splats 3000000
```

## 5. 自测

不依赖外部数据:`3dgs_selftest.py` 生成一个带纹理的合成房间,并写出真值位姿。

```bash
# 照片集:60 张 + 真值位姿
python scripts/3dgs_selftest.py --out ./selftest/photos --views 60
python scripts/3dgs_pipeline.py --photos ./selftest/photos --out ./selftest/run

# 连续环拍视频(20 秒),走视频入口
python scripts/3dgs_selftest.py --video ./selftest/walk.mp4
python scripts/3dgs_pipeline.py --video ./selftest/walk.mp4 --out ./selftest/run_video --video-fps 3
```

本机实测(第 1 节的配置):

| 环节 | 数据 | 结果 |
|---|---|---|
| gsplat CUDA 扩展编译 | — | 从零编译 575 秒(首次,`MAX_JOBS=4`,同时有训练在跑);之后 `--steps check` 约 3 秒 |
| `--steps check` | 10 万个高斯,640×480 | 前向+反向通过,梯度有效 |
| SfM,照片集 | 60 张 800×600 | 98 秒;注册 58/60;6145 个稀疏点;重投影误差 0.59 px |
| SfM 位姿精度 | 同上,对真值做相似对齐 | 相机位置平均误差 1.1 cm,最大 8.0 cm;焦距 715–764 px(真值 720) |
| 训练,照片集 | 7000 步 | 8.8 分钟;峰值显存 1.59 GB;101 万个高斯(第 5701 步触到上限);验证 PSNR 22.38 dB / SSIM 0.851 |
| 训练,照片集 | **默认 30000 步**(完整跑完) | 44.8 分钟;峰值显存 1.61 GB;902702 个高斯(第 5801 步触到上限后又被剪枝);验证 PSNR 第 14000 步最高 23.36 dB / 0.869,之后在 22.6–23.4 dB 间波动,第 30000 步 22.66 dB / 0.856 |
| OriEra 解码 + 渲染 | 7000 步的 `scene.ply` | `splat_cpu` 解码 197 ms;CPU 渲染 800×597 用时 1.55 秒;对照片 PSNR 22.25 dB |
| 视频入口 | 20 秒 20 fps 的环拍视频 | 抽帧 58 张;顺序匹配 SfM 56 秒;注册 58/58;7012 个稀疏点;重投影误差 0.57 px |
| 训练,视频帧 | 上一步抽出的 58 张,3000 步 | 48.5 万个高斯;峰值显存 0.81 GB;验证 PSNR 24.67 dB / SSIM 0.916 |
| **一条命令跑完,`--photos`** | 60 张照片,`--max-steps 2000` | SfM 95 秒 → 训练 1.6 分钟;26.4 万个高斯;验证 PSNR 21.67 dB / SSIM 0.843 |
| **一条命令跑完,`--video`** | 环拍视频,`--video-fps 3 --max-steps 2000` | 抽帧 58 张 → 顺序 SfM 57 秒 → 训练 1.7 分钟;26.8 万个高斯;验证 PSNR 24.79 dB / SSIM 0.924 |

体积:`scene.ply` 每个高斯 248 字节(3 阶球谐):101 万个约 252 MB,90 万个约 224 MB。

除最后两行外,上表各环节是分步实测的;最后两行是实际会敲的单命令,从空输出目录一路跑到 `scene.ply`(为省时只训 2000 步,质量看前面的 7000 / 30000 步两行)。

## 6. 尚未验证与已知限制

- **还没有用真实照片或真实视频跑过。** 上面的数字全部来自合成测试集:纯纹理、无光照、无运动模糊、无曝光变化、相机理想。自测通过说明链路跑得通、位姿和坐标约定是对的,**不代表真实场景的重建质量**。
- 合成测试集的纹理是逐像素随机噪声级别的,比真实墙面难拟合得多;7000 步的预览里模型明显偏糊、局部有灰雾(漂浮物)。在这份数据上训练更久提升有限:默认 30000 步完整跑一遍,验证 PSNR 最高 23.36 dB(第 14000 步),比 7000 步只多约 1 dB。真实照片通常平滑得多,但效果如何要实测才知道。
- **导出的是最后一步的模型,不是验证指标最高的那一步。** 30000 步那次运行最终 PSNR 22.66 dB,比中途峰值低 0.7 dB。想拿到峰值,把 `--max-steps` 设在 PSNR 曲线开始走平的位置(这份数据约 14000 步),或按 `scene_meta.json` 里的 `eval_log` 事后判断。
- 训练器是 gsplat 官方 `examples/simple_trainer.py` 主循环的精简重写:**不含**相机位姿优化、外观嵌入、深度监督、MCMC 策略。SfM 没解准的相机不会被训练修正。
- pycolmap 的 pip 版是 CPU SIFT,上百张照片可接受;更大的数据集请用 COLMAP 程序自己跑位姿,再用 `--dataset` 接入训练步。
- 视频抽帧按固定帧率取样,不按运动快慢自适应;运动模糊无法补救。
- GPU 端的渲染帧率、几百张照片的 SfM 耗时、30 分钟以上的长视频都没有测。

## 7. 许可

| 组件 | 许可 | 商用 |
|---|---|---|
| gsplat | Apache-2.0 | ✅ |
| COLMAP / pycolmap | BSD(以仓库 `LICENSE.txt` 为准) | ✅ |
| PyTorch | BSD-3 | ✅ |
| OpenCV | Apache-2.0 | ✅ |
| [INRIA 原版 3DGS](https://github.com/graphdeco-inria/gaussian-splatting) | Gaussian-Splatting License:仅限非商业(研究与评估) | ❌ 不要用 |

本管线只依赖 gsplat,不依赖 INRIA 原版实现。
