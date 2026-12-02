#!/usr/bin/env python3
"""3DGS 真实场景重建管线:照片/视频 → COLMAP 位姿 → gsplat 训练 → 3DGS PLY。

    照片目录 或 视频 ─extract/sfm→ COLMAP 工作区(去畸变 PINHOLE) ─train→ scene.ply
                                                                        → oriera_asset::ply::decode_splat_ply

用法:
    python scripts/3dgs_pipeline.py --photos ./office_photos --out ./office_3dgs             # sfm + train
    python scripts/3dgs_pipeline.py --video ./office.mp4 --out ./office_3dgs                 # 抽帧 + sfm + train
    python scripts/3dgs_pipeline.py --photos ./office_photos --out ./office_3dgs --steps sfm
    python scripts/3dgs_pipeline.py --dataset ./office_3dgs/dataset --out ./office_3dgs --steps train
    python scripts/3dgs_pipeline.py --steps check                                           # 环境自检

依赖:
    pip install torch gsplat pycolmap numpy pillow        (torch 须为 CUDA 版;视频输入另需 opencv-python-headless)
    Windows 上 gsplat 首次使用要编译 CUDA 扩展,需要 CUDA Toolkit(nvcc)与 MSVC Build Tools;
    gsplat 1.5.x 的 JIT 路径把 GCC 参数原样传给 MSVC 会编译失败,本脚本会用 MSVC 兼容的
    参数编译同一份源码,并按 gsplat 预编译 wheel 的布局安装(一次性)。

拍摄要点(照片或视频都适用):
    - 环绕场景慢慢走,相邻画面重叠 60% 以上,最后回到起点闭合一圈;别只朝一个方向拍。
    - 慢速快门会糊:光线不足时靠稳、别边走边甩镜头。锁定对焦与曝光,别用人像/夜景等
      计算摄影模式(几何会被改)。关掉滤镜与防抖裁切。
    - 避开白墙、玻璃、镜面、纯色地面;避开走动的人、电视、风扇等会动的东西。
    - 照片 80–300 张;视频 1–3 分钟,慢慢环拍。HEIC 先导出成 JPG。

诚实边界:
    - 训练器是对 gsplat 官方 examples/simple_trainer.py 主循环的精简重写(同样的 SfM 点云
      初始化、DefaultStrategy 致密化、SH 阶数调度、L1+SSIM 损失);**不含**位姿优化、
      外观嵌入、深度监督、MCMC 策略。
    - SfM 的世界坐标只有相似变换意义(尺度任意)。需要米制尺度时用 --world-scale 换算。
    - pycolmap 的 pip wheel 是 CPU 版 SIFT;上百张照片可接受,更大的数据集请用 COLMAP
      程序自己跑位姿,再用 --dataset 接入训练步。
    - 视频抽帧按固定帧率取样(不按运动快慢自适应),运动模糊无法补救。
"""
from __future__ import annotations

import argparse
import importlib.machinery
import importlib.util
import json
import math
import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

IMAGE_EXTS = (".jpg", ".jpeg", ".png")
SH_C0 = 0.28209479177387814


def log(msg: str) -> None:
    print(f"[3dgs] {msg}", flush=True)


# ── Windows 原生构建环境 ──────────────────────────────────────────────────────


def _machine_env(name: str) -> str | None:
    """已安装程序写进系统环境变量的值(对安装前就打开的 shell 不可见,所以读注册表)。"""
    if os.name != "nt":
        return None
    import winreg

    try:
        with winreg.OpenKey(
            winreg.HKEY_LOCAL_MACHINE, r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment"
        ) as key:
            return winreg.QueryValueEx(key, name)[0]
    except OSError:
        return None


def find_cuda_home(explicit: str | None = None) -> Path | None:
    nvcc = "nvcc.exe" if os.name == "nt" else "nvcc"
    for cand in (
        explicit,
        os.environ.get("CUDA_HOME"),
        os.environ.get("CUDA_PATH"),
        _machine_env("CUDA_PATH"),
    ):
        if cand and (Path(cand) / "bin" / nvcc).is_file():
            return Path(cand)
    if os.name == "nt":
        root = Path(os.environ.get("ProgramFiles", r"C:\Program Files"))
        root /= "NVIDIA GPU Computing Toolkit" / "CUDA"
        found = sorted(root.glob(f"v*/bin/{nvcc}"), key=lambda p: p.parent.parent.name, reverse=True)
        if found:
            return found[0].parent.parent
    else:
        for cand in ("/usr/local/cuda", *sorted(Path("/usr/local").glob("cuda-*"), reverse=True)):
            if (Path(cand) / "bin" / nvcc).is_file():
                return Path(cand)
    return None


def find_vcvarsall() -> Path | None:
    if os.name != "nt":
        return None
    vswhere = Path(os.environ.get("ProgramFiles(x86)", r"C:\Program Files (x86)"))
    vswhere = vswhere / "Microsoft Visual Studio" / "Installer" / "vswhere.exe"
    if not vswhere.is_file():
        return None
    out = subprocess.run(
        [
            str(vswhere),
            "-latest",
            "-products",
            "*",
            "-requires",
            "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
            "-property",
            "installationPath",
        ],
        capture_output=True,
        text=True,
    )
    for line in out.stdout.splitlines():
        path = Path(line.strip()) / "VC" / "Auxiliary" / "Build" / "vcvarsall.bat"
        if path.is_file():
            return path
    return None


def reexec_in_build_env(cuda_home: Path | None) -> None:
    """Windows:gsplat 的 CUDA 扩展要 cl.exe + nvcc 都在环境里才编得过。
    当前 shell 没有它们时,经 vcvarsall 后用同一命令行重启自身(只重启一次)。"""
    marker = "ORIERA_3DGS_BUILD_ENV"
    if os.name != "nt" or os.environ.get(marker) == "1":
        return
    if shutil.which("cl") and shutil.which("nvcc"):
        os.environ[marker] = "1"
        return
    vcvars = find_vcvarsall()
    if vcvars is None or cuda_home is None:
        missing = "MSVC Build Tools" if vcvars is None else "CUDA Toolkit(nvcc)"
        sys.exit(
            f"编译 gsplat 的 CUDA 扩展还缺 {missing}。\n"
            "  MSVC:  https://visualstudio.microsoft.com/visual-cpp-build-tools/\n"
            "  CUDA:  https://developer.nvidia.com/cuda-downloads(版本与 torch 的 CUDA 一致)"
        )
    command = subprocess.list2cmdline([sys.executable, str(Path(__file__).resolve()), *sys.argv[1:]])
    command = command.replace("%", "%%")
    lines = [
        "@echo off",
        f'call "{vcvars}" x64 >nul 2>&1',
        f'set "{marker}=1"',
        f'set "CUDA_HOME={cuda_home}"',
        f'set "PATH={cuda_home}\\bin;%PATH%"',
        f"{command}",
        "exit /b %ERRORLEVEL%",
    ]
    bat = Path(tempfile.gettempdir()) / "oriera_3dgs_build_env.bat"
    try:
        bat.write_text("\r\n".join(lines) + "\r\n", encoding="mbcs")
    except UnicodeEncodeError:
        # 路径里有 ANSI 代码页表示不了的字符:切到 UTF-8 代码页。
        bat.write_text("chcp 65001 >nul\r\n" + "\r\n".join(lines) + "\r\n", encoding="utf-8")
    log("已补上 MSVC + CUDA 构建环境,重启自身…")
    raise SystemExit(subprocess.call([str(bat)]))


def ensure_cuda_home_env(cuda_home: Path | None) -> None:
    """torch 按 CUDA_HOME / CUDA_PATH 找 nvcc;给当前进程补上。"""
    if cuda_home is None or os.environ.get("CUDA_HOME") or os.environ.get("CUDA_PATH"):
        return
    os.environ["CUDA_HOME"] = str(cuda_home)


def _ensure_gsplat_csrc() -> None:
    """gsplat 1.5.x(PyPI wheel)在 Windows 上的 JIT 编译会失败:它把
    `extra_cflags = ["-O3", "-Wno-attributes"]` 无条件传给编译器,而 MSVC 的 cl 拒收
    `/Wno-attributes`(D8021)。这里用同一份源码、cl 接受的参数经 torch 的 JIT 机制编译,
    并按 gsplat 预编译 wheel 的同名布局(`gsplat/csrc.<ext>`)安装,之后 `import gsplat`
    走它自己的预编译分支。已在则不动。"""
    spec = importlib.util.find_spec("gsplat")
    if spec is None or not spec.submodule_search_locations:
        return
    pkg = Path(next(iter(spec.submodule_search_locations)))
    if (pkg / "csrc" / "__init__.py").is_file():
        return  # 该版本把 csrc 做成了普通包:布局不同,不碰
    target = pkg / f"csrc{importlib.machinery.EXTENSION_SUFFIXES[0]}"
    if target.exists():
        return

    import torch
    from torch.utils.cpp_extension import _get_build_directory

    if not torch.cuda.is_available():
        sys.exit("编译 gsplat 需要先有可用的 CUDA(当前 torch 报告 cuda=False)。")
    log("gsplat 的 CUDA 扩展尚未编译(仅首次;通常需要几分钟)…")
    build_dir = Path(_get_build_directory("gsplat_csrc_msvc", verbose=False))
    build_dir.mkdir(parents=True, exist_ok=True)
    env = dict(os.environ, MAX_JOBS=os.environ.get("MAX_JOBS", "4"))  # 默认并行度会吃满内存
    started = time.time()
    # 编译并试加载放在子进程里:同一个扩展模块不能在一个进程里初始化两次(CPython 会把
    # 第一次的模块内容拷进第二次,pybind11 随即报「类型已注册」),而本进程随后还要以
    # gsplat.csrc 的名字加载它。
    result = subprocess.run(
        [sys.executable, "-c", _BUILD_GSPLAT, str(pkg / "cuda"), str(build_dir)], env=env
    )
    built = build_dir / "csrc.pyd"
    if result.returncode != 0 or not built.is_file():
        sys.exit(
            "gsplat 的 CUDA 扩展编译失败。请确认 CUDA Toolkit(nvcc)与 MSVC Build Tools 已安装,"
            "且 CUDA Toolkit 的版本与 torch 的一致。"
        )
    shutil.copy2(built, target)
    log(f"gsplat CUDA 扩展已编译并安装({time.time() - started:.0f}s)→ {target}")


_BUILD_GSPLAT = """
import glob
import sys

from torch.utils.cpp_extension import load

cuda_dir, build_dir = sys.argv[1], sys.argv[2]
load(
    name="csrc",
    sources=sorted(glob.glob(cuda_dir + "/csrc/*.cu"))
    + sorted(glob.glob(cuda_dir + "/csrc/*.cpp"))
    + [cuda_dir + "/ext.cpp"],
    extra_cflags=["/O2"],
    extra_cuda_cflags=["-O3", "-use_fast_math"],
    extra_include_paths=[cuda_dir + "/include", cuda_dir + "/csrc/third_party/glm"],
    build_directory=build_dir,
    verbose=True,
)
"""


# ── check ────────────────────────────────────────────────────────────────────


def cmd_check(args: argparse.Namespace) -> None:
    import torch

    log(f"torch {torch.__version__} | CUDA 可用: {torch.cuda.is_available()}")
    if torch.cuda.is_available():
        props = torch.cuda.get_device_properties(0)
        log(f"GPU: {props.name}({props.total_memory / 2**30:.1f} GB)")
    import pycolmap

    log(f"pycolmap {pycolmap.__version__} | SIFT GPU: {pycolmap.has_cuda}")
    if not torch.cuda.is_available():
        sys.exit("训练需要 CUDA 版 torch(当前不可用)。")

    if os.name == "nt":
        _ensure_gsplat_csrc()  # 必须先于任何对 gsplat 的 import
    from gsplat import rasterization

    torch.manual_seed(0)
    n = 100_000
    means = (torch.rand(n, 3, device="cuda") * 4 - 2).requires_grad_(True)  # 叶子张量,反向后才留梯度
    quats = torch.nn.functional.normalize(torch.rand(n, 4, device="cuda"), dim=-1)
    scales = torch.rand(n, 3, device="cuda") * 0.05 + 0.005
    opac = torch.rand(n, device="cuda")
    colors = torch.rand(n, 1, 3, device="cuda")
    K = torch.tensor([[500.0, 0, 320], [0, 500, 240], [0, 0, 1]], device="cuda")[None]
    view = torch.eye(4, device="cuda")[None]  # world-to-camera:相机在 z=-6 朝 +z 看向原点
    view[0, 2, 3] = 6.0
    started = time.time()
    renders, alphas, _ = rasterization(means, quats, scales, opac, colors, view, K, 640, 480, sh_degree=0)
    renders.float().mean().backward()
    torch.cuda.synchronize()
    log(
        f"gsplat 前向+反向: 输出 {tuple(renders.shape)} | 平均不透明度 {alphas.float().mean().item():.3f} "
        f"| 梯度有效: {bool(torch.isfinite(means.grad).all())} | {time.time() - started:.1f}s(含首次编译)"
    )
    log("环境就绪。")


# ── sfm ──────────────────────────────────────────────────────────────────────


def list_images(photo_dir: Path) -> list[Path]:
    return sorted(p for p in photo_dir.iterdir() if p.is_file() and p.suffix.lower() in IMAGE_EXTS)


def cmd_extract(args: argparse.Namespace) -> None:
    """视频 → 照片:每秒取 --video-fps 帧,长边压到 --max-image-size,存成 JPG。"""
    try:
        import cv2
        import numpy as np
    except ImportError:
        sys.exit("视频抽帧需要 OpenCV:pip install opencv-python-headless(或者先用别的工具抽成 JPG 再用 --photos)。")

    video = Path(args.video).resolve()
    capture = cv2.VideoCapture(str(video))
    if not capture.isOpened():
        sys.exit(f"打不开视频 {video}(编码不受支持时,请先用别的工具转成 H.264 MP4)。")
    source_fps = capture.get(cv2.CAP_PROP_FPS) or 30.0
    step = max(1, round(source_fps / args.video_fps))
    # 手机竖拍的视频靠旋转元数据摆正;后端没自动转时手动转。
    orientation = int(capture.get(cv2.CAP_PROP_ORIENTATION_META)) % 360 if hasattr(cv2, "CAP_PROP_ORIENTATION_META") else 0
    auto_rotate = bool(capture.get(cv2.CAP_PROP_ORIENTATION_AUTO)) if hasattr(cv2, "CAP_PROP_ORIENTATION_AUTO") else True
    out = Path(args.out).resolve()
    photos = out / "photos"
    if photos.exists():
        shutil.rmtree(photos)
    photos.mkdir(parents=True)
    turns = {90: cv2.ROTATE_90_COUNTERCLOCKWISE, 180: cv2.ROTATE_180, 270: cv2.ROTATE_90_CLOCKWISE}

    total = kept = 0
    while True:
        ok, frame = capture.read()
        if not ok:
            break
        if total % step == 0:
            if orientation and not auto_rotate:
                frame = cv2.rotate(frame, turns[orientation])
            height, width = frame.shape[:2]
            factor = min(1.0, args.max_image_size / max(width, height))
            if factor < 1.0:
                frame = cv2.resize(frame, (round(width * factor), round(height * factor)), interpolation=cv2.INTER_AREA)
            cv2.imwrite(str(photos / f"frame_{kept:05d}.jpg"), frame, [cv2.IMWRITE_JPEG_QUALITY, 95])
            kept += 1
        total += 1
    capture.release()
    log(f"{video.name}: {source_fps:.1f}fps 共 {total} 帧 | 每 {step} 帧取 1 帧 → {kept} 张 → {photos}")
    if kept < 10:
        sys.exit("抽出的帧太少:把 --video-fps 调高(比如 4),或拍长一点。")
    if kept > 400:
        log(f"警告:{kept} 张偏多,SfM 会比较慢(可以把 --video-fps 调低到 1–2)。")


def cmd_sfm(args: argparse.Namespace) -> None:
    import pycolmap

    photos = Path(args.photos).resolve()
    images = list_images(photos)
    if not images:
        sys.exit(f"{photos} 下没有 .jpg/.jpeg/.png(HEIC 请先转 JPG)。")
    if len(images) < 10:
        log(f"警告:只有 {len(images)} 张照片,SfM 很可能失败(建议 80–200 张)。")
    out = Path(args.out).resolve()
    work, dataset = out / "sfm", out / "dataset"
    if work.exists():
        shutil.rmtree(work)
    if dataset.exists():
        shutil.rmtree(dataset)
    work.mkdir(parents=True)
    database = work / "database.db"

    started = time.time()
    log(f"[1/4] 特征提取:{len(images)} 张(CPU SIFT)…")
    # 只交按扩展名筛过的图片:直接给目录的话,pycolmap 会把目录里的其它文件(如 .json、
    # .db、desktop.ini)也当图片读,每个报一条 BITMAP_ERROR。参数名各版本不同。
    names = [p.name for p in images]
    doc = getattr(pycolmap.extract_features, "__doc__", "") or ""  # pybind 函数没有 inspect 签名,只有 docstring
    list_kwarg = next((k for k in ("image_names", "image_path_list") if f"{k}:" in doc), None)
    if list_kwarg:
        pycolmap.extract_features(database, photos, camera_mode=pycolmap.CameraMode.AUTO, **{list_kwarg: names})
    else:
        pycolmap.extract_features(database, photos, camera_mode=pycolmap.CameraMode.AUTO)
    log(f"[2/4] 特征匹配({args.matcher})…")
    if args.matcher == "sequential":
        pycolmap.match_sequential(database)
    else:
        pycolmap.match_exhaustive(database)
    log("[3/4] 增量建图(求相机位姿与稀疏点云)…")
    maps = pycolmap.incremental_mapping(database, photos, work / "raw")
    if not maps:
        sys.exit(
            "SfM 没有重建出任何模型。常见原因:照片间重叠不足、场景缺纹理(白墙/玻璃)、"
            "全部朝同一方向拍。请加大重叠、绕场景多角度拍后重试。"
        )
    best = max(maps.values(), key=lambda r: r.num_reg_images())
    model_dir = work / "sparse" / "0"
    model_dir.mkdir(parents=True)
    best.write(model_dir)
    report = {
        "images": len(images),
        "models": len(maps),
        "registered_images": best.num_reg_images(),
        "points3d": best.num_points3D(),
        "mean_reprojection_error_px": best.compute_mean_reprojection_error(),
        "seconds": round(time.time() - started, 1),
    }
    log(
        f"      注册 {report['registered_images']}/{len(images)} 张 | 稀疏点 {report['points3d']} "
        f"| 平均重投影误差 {report['mean_reprojection_error_px']:.2f}px | {len(maps)} 个模型"
    )
    if report["registered_images"] < 10 or report["points3d"] < 100:
        sys.exit("注册成功的照片太少(或稀疏点太少),不足以训练。请改善拍摄后重试。")
    if report["registered_images"] < 0.6 * len(images):
        log("警告:超过 40% 的照片没注册上,未注册部分不参与训练。")

    log(f"[4/4] 去畸变 + 缩放到最长边 {args.max_image_size}px …")
    options = pycolmap.UndistortCameraOptions()
    options.max_image_size = args.max_image_size
    pycolmap.undistort_images(
        output_path=dataset,
        input_path=model_dir,
        image_path=photos,
        output_type="COLMAP",
        undistort_options=options,
    )
    (out / "sfm_report.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
    log(f"SfM 完成({report['seconds']}s)→ COLMAP 工作区 {dataset}")


# ── train ────────────────────────────────────────────────────────────────────


def load_colmap_dataset(dataset_dir: Path, max_side: int) -> dict:
    """读 COLMAP 工作区(images/ + sparse/0 或 sparse/):返回位姿、内参、图像与 SfM 点云。"""
    import numpy as np
    import pycolmap
    import torch
    from PIL import Image

    for sparse in (dataset_dir / "sparse" / "0", dataset_dir / "sparse"):
        if (sparse / "images.bin").is_file() or (sparse / "images.txt").is_file():
            break
    else:
        sys.exit(f"{dataset_dir} 不是 COLMAP 工作区(需要 images/ 与 sparse/0/)。")
    rec = pycolmap.Reconstruction(str(sparse))
    samples = []
    for image_id in rec.images.keys():
        image = rec.images[image_id]
        if not image.has_pose:
            continue
        camera = rec.cameras[image.camera_id]
        if camera.model != pycolmap.CameraModelId.PINHOLE:
            sys.exit(f"{image.name} 的相机不是 PINHOLE:请先去畸变(sfm 步骤会自动做)。")
        with Image.open(dataset_dir / "images" / image.name) as img:
            img = img.convert("RGB")
            if (img.width, img.height) != (camera.width, camera.height):
                img = img.resize((camera.width, camera.height), Image.LANCZOS)
            factor = min(1.0, max_side / max(img.size))
            if factor < 1.0:
                img = img.resize((round(img.width * factor), round(img.height * factor)), Image.LANCZOS)
            pixels = torch.from_numpy(np.asarray(img).copy())
        K = np.array(camera.calibration_matrix(), dtype=np.float64)
        K[:2] *= factor
        # pycolmap 各版本不一致:cam_from_world 有的是属性、有的是方法。
        pose = image.cam_from_world() if callable(image.cam_from_world) else image.cam_from_world
        view = np.eye(4)
        view[:3] = np.array(pose.matrix(), dtype=np.float64)  # world → camera
        samples.append(
            {
                "name": image.name,
                "image": pixels,
                "viewmat": torch.tensor(view, dtype=torch.float32),
                "K": torch.tensor(K, dtype=torch.float32),
            }
        )
    ids = list(rec.points3D.keys())
    points = np.array([rec.points3D[i].xyz for i in ids], dtype=np.float32).reshape(-1, 3)
    colors = np.array([rec.points3D[i].color for i in ids], dtype=np.uint8).reshape(-1, 3)
    return {"samples": samples, "points": points, "point_colors": colors}


def knn_distance(points, neighbors: int = 4, chunk: int = 4096):
    """每个点到最近 `neighbors` 个邻点的平均距离(分块,避免 N×N 一次性分配)。"""
    import torch

    n = points.shape[0]
    neighbors = max(2, min(neighbors, n))
    out = torch.empty(n)
    for start in range(0, n, chunk):
        block = points[start : start + chunk]
        dist = torch.cdist(block, points)
        out[start : start + chunk] = dist.topk(neighbors, dim=1, largest=False).values[:, 1:].mean(dim=1)
    return out


def ssim(x, y, levels: int = 5):
    """多尺度结构相似度(11×11 高斯窗,sigma=1.5,valid 卷积,逐级 2× 下采样)。
    与 3DGS 参考实现里 fused_ssim 的口径一致,这里用纯 torch 实现,不引入额外依赖。"""
    import torch
    import torch.nn.functional as F

    window = 11
    g = torch.exp(-((torch.arange(window, dtype=torch.float32) - window // 2) ** 2) / (2 * 1.5**2))
    g = (g / g.sum()).unsqueeze(1)
    conv = lambda t: F.conv2d(t, kernel, groups=3)
    kernel = (g @ g.T)[None, None].expand(3, 1, window, window).contiguous().to(x.device)
    c1, c2 = 0.01**2, 0.03**2
    values = []
    for _ in range(levels):
        if min(x.shape[-2:]) < window:
            break
        mu_x, mu_y = conv(x), conv(y)
        var_x = conv(x * x) - mu_x * mu_x
        var_y = conv(y * y) - mu_y * mu_y
        cov = conv(x * y) - mu_x * mu_y
        values.append((((2 * mu_x * mu_y + c1) * (2 * cov + c2)) / ((mu_x**2 + mu_y**2 + c1) * (var_x + var_y + c2))).mean())
        x, y = F.avg_pool2d(x, 2), F.avg_pool2d(y, 2)
    return torch.stack(values).mean()


def write_splat_ply(path: Path, means, log_scales, quats_wxyz, opacities_logit, sh0, shN) -> None:
    """按 3DGS 通用 PLY 布局写盘(x,y,z,nx,ny,nz,f_dc_0..2,f_rest_*,opacity,scale_0..2,rot_0..3;
    rot 为 w,x,y,z;opacity/scale 存激活前的值)。与 oriera_asset::ply::decode_splat_ply 对齐。"""
    import numpy as np

    n, k = sh0.shape[0], 1 + shN.shape[1]
    rest = shN.transpose(0, 2, 1).reshape(n, -1)  # f_rest_{i + c*(K-1)}:逐通道、通道内按系数
    zeros = np.zeros((n, 3), dtype=np.float32)
    columns = [
        means, zeros, sh0.reshape(n, 3), rest, opacities_logit[:, None], log_scales, quats_wxyz,
    ]
    header = ["ply", "format binary_little_endian 1.0", f"element vertex {n}"]
    names = ["x", "y", "z", "nx", "ny", "nz", "f_dc_0", "f_dc_1", "f_dc_2"]
    names += [f"f_rest_{i}" for i in range(rest.shape[1])]
    names += ["opacity", "scale_0", "scale_1", "scale_2", "rot_0", "rot_1", "rot_2", "rot_3"]
    header += [f"property float {name}" for name in names] + ["end_header", ""]
    with open(path, "wb") as f:
        f.write("\n".join(header).encode("ascii"))
        f.write(np.concatenate([np.asarray(c, dtype="<f4") for c in columns], axis=1).tobytes())


def cmd_train(args: argparse.Namespace) -> None:
    import numpy as np
    import torch
    import torch.nn.functional as F
    from PIL import Image

    if os.name == "nt":
        _ensure_gsplat_csrc()  # 必须先于任何对 gsplat 的 import
    from gsplat import rasterization
    from gsplat.strategy import DefaultStrategy

    if not torch.cuda.is_available():
        sys.exit("训练需要 CUDA 版 torch(当前 torch 报告 cuda=False)。")
    device = "cuda"
    torch.manual_seed(args.seed)
    rng = np.random.default_rng(args.seed)
    out = Path(args.out).resolve()
    out.mkdir(parents=True, exist_ok=True)
    dataset = Path(args.dataset).resolve() if args.dataset else out / "dataset"

    data = load_colmap_dataset(dataset, args.train_max_side)
    samples, points = data["samples"], torch.from_numpy(data["points"])
    if len(points) < 100:
        sys.exit(f"稀疏点云只有 {len(points)} 个点,无法初始化高斯。")

    # 世界归一化(训练在单位球尺度内进行;导出时还原到 SfM 坐标)。中心取中位数、半径取
    # 99 分位:少数离群的稀疏点不该撑大场景尺度;离场景很远的点直接不拿来初始化。
    center = points.median(dim=0).values
    offset = points - center
    radius = torch.quantile(offset.norm(dim=1), 0.99)
    scene_scale = 1.1 * radius
    for s in samples:
        # p' = (p - center) / scene_scale ⇒ R·p' + t' = (R·p + R·center + t) / scene_scale:
        # 中心要先转到相机坐标系再合并进平移量(直接相减会漏掉旋转)。
        rotation = s["viewmat"][:3, :3].clone()
        translation = s["viewmat"][:3, 3].clone()
        s["viewmat"] = s["viewmat"].clone()
        s["viewmat"][:3, 3] = (translation + rotation @ center.to(torch.float32)) / scene_scale
        s["image"] = s["image"].to(device)
    inliers = offset.norm(dim=1) < 5.0 * radius
    points = offset[inliers] / scene_scale
    colors = torch.from_numpy(data["point_colors"]).float()[inliers] / 255.0
    # 归一化之后的场景半径(约为 1)。致密化策略的「多大该分裂」阈值和位置学习率都以它为准,
    # 必须用归一化坐标里的量——传归一化之前的 scene_scale 会让阈值放大十几倍,高斯永远不被分裂。
    norm_scale = float(points.norm(dim=1).max())
    if points.shape[0] > args.init_num_pts:
        pick = torch.from_numpy(rng.choice(points.shape[0], args.init_num_pts, replace=False))
        points, colors = points[pick], colors[pick]

    # 训练/验证划分:每 test_every 张留一张做验证。
    every = args.test_every if len(samples) >= 2 * args.test_every else 1
    val_ids = list(range(0, len(samples), every)) if every > 1 else []
    train_ids = [i for i in range(len(samples)) if i not in val_ids] or list(range(len(samples)))

    # 高斯初始化:位置 = SfM 点;尺度 = 到最近邻的平均距离;颜色 = 点云 RGB → SH DC。
    n = points.shape[0]
    splats = torch.nn.ParameterDict(
        {
            "means": torch.nn.Parameter(points),
            "scales": torch.nn.Parameter(knn_distance(points).clamp_min(1e-9).log()[:, None].repeat(1, 3)),
            "quats": torch.nn.Parameter(torch.rand(n, 4)),
            "opacities": torch.nn.Parameter(torch.full((n,), math.log(0.1 / 0.9))),
            "sh0": torch.nn.Parameter(((colors - 0.5) / SH_C0)[:, None, :]),
            "shN": torch.nn.Parameter(torch.zeros(n, (args.sh_degree + 1) ** 2 - 1, 3)),
        }
    ).to(device)
    means_lr = 1.6e-4 * norm_scale
    optimizers = {
        name: torch.optim.Adam([{"params": splats[name], "lr": lr}], eps=1e-15, betas=(0.9, 0.999))
        for name, lr in (
            ("means", means_lr),
            ("scales", 5e-3),
            ("quats", 1e-3),
            ("opacities", 5e-2),
            ("sh0", 2.5e-3),
            ("shN", 2.5e-3 / 20),
        )
    }
    strategy = DefaultStrategy(verbose=False)
    strategy.check_sanity(splats, optimizers)
    state = strategy.initialize_state(scene_scale=norm_scale)
    log(
        f"{len(samples)} 张图(训练 {len(train_ids)} / 验证 {len(val_ids)})| 初始高斯 {n} | "
        f"最大 {args.max_steps} 步 | 场景尺度 {float(scene_scale):.3g}"
    )

    def render(index: int, sh_degree: int):
        s = samples[index]
        quats = torch.nn.functional.normalize(splats["quats"], dim=-1)
        renders, _, info = rasterization(
            means=splats["means"],
            quats=quats,
            scales=splats["scales"].exp(),
            opacities=splats["opacities"].sigmoid(),
            colors=torch.cat([splats["sh0"], splats["shN"]], dim=1),
            viewmats=s["viewmat"][None].to(device),
            Ks=s["K"][None].to(device),
            width=s["image"].shape[1],
            height=s["image"].shape[0],
            packed=False,
            absgrad=strategy.absgrad,
            rasterize_mode="classic",
            sh_degree=sh_degree,
        )
        return renders[..., :3].float(), info

    def evaluate(indices: list[int]) -> dict:
        psnrs, ssims = [], []
        with torch.no_grad():
            for i in indices:
                estimate, _ = render(i, args.sh_degree)
                gt = samples[i]["image"][None].float() / 255.0
                mse = ((estimate - gt) ** 2).mean().item()
                psnrs.append(-10 * math.log10(mse))
                ssims.append(ssim(estimate.permute(0, 3, 1, 2), gt.permute(0, 3, 1, 2)).item())
        return {
            "psnr": sum(psnrs) / len(psnrs) if psnrs else None,
            "ssim": sum(ssims) / len(ssims) if ssims else None,
        }

    stats, started, capped = [], time.time(), False
    for step in range(args.max_steps):
        if not capped and splats["means"].shape[0] > args.max_splats:
            strategy.grow_grad2d = float("inf")  # 不再增密;剪枝与不透明度重置照常
            capped = True
            log(f"第 {step} 步:高斯数超过上限 {args.max_splats},停止增密(可用 --max-splats 调整)。")
        index = train_ids[int(rng.integers(len(train_ids)))]
        sh_degree = min(step // args.sh_degree_interval, args.sh_degree)
        estimate, info = render(index, sh_degree)
        strategy.step_pre_backward(params=splats, optimizers=optimizers, state=state, step=step, info=info)
        gt = samples[index]["image"][None].float() / 255.0
        l1 = F.l1_loss(estimate, gt)
        loss = 0.8 * l1 + 0.2 * (1.0 - ssim(estimate.permute(0, 3, 1, 2), gt.permute(0, 3, 1, 2)))
        loss.backward()
        for optimizer in optimizers.values():
            optimizer.step()
            optimizer.zero_grad(set_to_none=True)
        strategy.step_post_backward(
            params=splats, optimizers=optimizers, state=state, step=step, info=info, packed=False
        )

        last = (step + 1) % args.eval_every == 0 or step + 1 == args.max_steps
        if (step + 1) % args.log_every == 0 or last:
            elapsed = time.time() - started
            log(
                f"步 {step + 1:>6}/{args.max_steps} | loss {loss.item():.4f} | 高斯 {splats['means'].shape[0]} "
                f"| {elapsed / (step + 1):.3f}s/步"
            )
        if last:
            entry = {"step": step + 1, "loss": loss.item(), "splats": int(splats['means'].shape[0])}
            entry.update(evaluate(val_ids) if val_ids else evaluate(train_ids[: min(4, len(train_ids))]))
            entry["scope"] = "val" if val_ids else "train"
            stats.append(entry)
            log(f"      {'验证' if val_ids else '训练(子集)'} PSNR {entry['psnr']:.2f}dB | SSIM {entry['ssim']:.3f}")
    seconds = time.time() - started

    # 导出:还原到 SfM 世界坐标(再乘用户给的尺度换算),校验四元数并归一化。
    world_scale = float(scene_scale) * args.world_scale
    means = (splats["means"].detach() * world_scale + center.to(device).float()).cpu().numpy()
    log_scales = (splats["scales"].detach() + math.log(world_scale)).cpu().numpy()
    quats = torch.nn.functional.normalize(splats["quats"].detach(), dim=-1).cpu().numpy()
    opac = splats["opacities"].detach().cpu().numpy()
    ply = out / "scene.ply"
    write_splat_ply(
        ply, means, log_scales, quats, opac,
        splats["sh0"].detach().cpu().numpy(), splats["shN"].detach().cpu().numpy(),
    )
    for rank, index in enumerate(val_ids[:4]):
        with torch.no_grad():
            estimate, _ = render(index, args.sh_degree)
        pair = torch.cat([samples[index]["image"][None].float() / 255.0, estimate.clamp(0, 1)], dim=2)
        Image.fromarray((pair[0].cpu().numpy() * 255).round().astype(np.uint8)).save(out / f"preview_{rank}.png")
    meta = {
        "ply": ply.name,
        "splats": int(splats["means"].shape[0]),
        "sh_degree": args.sh_degree,
        "steps": args.max_steps,
        "train_images": len(train_ids),
        "val_images": len(val_ids),
        "train_seconds": round(seconds, 1),
        "peak_vram_gb": round(torch.cuda.max_memory_allocated() / 2**30, 2),
        "final": stats[-1],
        "eval_log": stats,
        "coordinate_frame": "SfM 世界坐标 × world_scale(尺度任意,需米制请用 --world-scale)",
        "world_scale_applied": args.world_scale,
        "torch": torch.__version__,
    }
    import gsplat

    meta["gsplat"] = getattr(gsplat, "__version__", "?")
    # assets 节输入（RFC 0006 决议 2：digest = 文件 SHA-256）：供 oriera.sfp/1
    # 的 assets 节消费（oriera_asset::scene_fp::AssetRef）——场景指纹的
    # 「换一颗 PLY 指纹就变」由这里供给数据。
    import hashlib

    ply_sha = hashlib.sha256(ply.read_bytes()).hexdigest()
    meta["assets"] = [{"id": ply.name, "sha256": ply_sha, "bytes": ply.stat().st_size}]
    (out / "scene_meta.json").write_text(json.dumps(meta, indent=2), encoding="utf-8")
    log(
        f"训练完成:{meta['splats']} 个高斯 | {seconds / 60:.1f} 分钟 | 峰值显存 {meta['peak_vram_gb']} GB → {ply}"
    )


# ── entry ────────────────────────────────────────────────────────────────────


def main() -> None:
    parser = argparse.ArgumentParser(
        description="3DGS 真实场景重建管线:照片/视频 → COLMAP 位姿 → gsplat 训练 → 3DGS PLY",
        formatter_class=argparse.RawDescriptionHelpFormatter,
        epilog=__doc__,
    )
    parser.add_argument("--steps", help="逗号分隔:extract,sfm,train,check(给 --video 时默认 extract,sfm,train,否则 sfm,train)")
    parser.add_argument("--video", help="输入视频:先抽帧成照片,再做 sfm")
    parser.add_argument("--video-fps", type=float, default=2.0, help="视频每秒取几帧(默认 2)")
    parser.add_argument("--photos", help="照片目录(sfm 的输入)")
    parser.add_argument("--dataset", help="已有的 COLMAP 工作区(images/ + sparse/),跳过 sfm 直接训练")
    parser.add_argument("--out", default="3dgs_out", help="输出目录")
    parser.add_argument("--matcher", choices=("exhaustive", "sequential"),
                        help="特征匹配方式:视频抽的帧默认 sequential(只匹配时间上相邻的帧,更快),照片默认 exhaustive")
    parser.add_argument("--max-image-size", type=int, default=1600, help="去畸变时把最长边缩到多少像素")
    parser.add_argument("--train-max-side", type=int, default=800, help="训练时输入图像的最长边")
    parser.add_argument("--max-steps", type=int, default=30_000)
    parser.add_argument("--sh-degree", type=int, choices=(0, 1, 2, 3), default=3)
    parser.add_argument("--sh-degree-interval", type=int, default=1000, help="每隔多少步升一阶 SH")
    parser.add_argument("--init-num-pts", type=int, default=100_000, help="SfM 点过多时随机抽到这个数再初始化")
    parser.add_argument("--max-splats", type=int, default=1_000_000, help="超过则停止增密(小显存保护)")
    parser.add_argument("--test-every", type=int, default=8, help="每 N 张留 1 张做验证")
    parser.add_argument("--eval-every", type=int, default=2000)
    parser.add_argument("--log-every", type=int, default=200)
    parser.add_argument("--world-scale", type=float, default=1.0,
                        help="SfM 坐标 → 米的换算系数(尺度任意;实测一段距离即可求出)")
    parser.add_argument("--cuda-home", help="CUDA Toolkit 路径(默认自动探测)")
    parser.add_argument("--seed", type=int, default=42)
    args = parser.parse_args()

    args.steps = args.steps or ("extract,sfm,train" if args.video else "sfm,train")
    args.matcher = args.matcher or ("sequential" if args.video else "exhaustive")
    steps = [s.strip() for s in args.steps.split(",") if s.strip()]
    unknown = [s for s in steps if s not in ("check", "extract", "sfm", "train")]
    if unknown:
        parser.error(f"未知步骤: {unknown}(可选 check / extract / sfm / train)")
    if args.video and "extract" not in steps:
        parser.error("给了 --video 就要包含 extract 步骤(或改用 --photos 指向已抽好的帧)。")
    if "extract" in steps and not args.video:
        parser.error("跑 extract 需要提供 --video。")
    if "train" in steps and "sfm" not in steps and not args.dataset:
        parser.error("只跑 train 需要提供 --dataset(或同时跑 sfm)。")
    if "sfm" in steps and not args.photos:
        if "extract" in steps:
            args.photos = str(Path(args.out).resolve() / "photos")
        else:
            parser.error("跑 sfm 需要提供 --photos(或 --video)。")
    if any(s in steps for s in ("check", "train")):
        cuda_home = find_cuda_home(args.cuda_home)
        reexec_in_build_env(cuda_home)
        ensure_cuda_home_env(cuda_home)
    for step in steps:
        if step == "check":
            cmd_check(args)
        elif step == "extract":
            cmd_extract(args)
        elif step == "sfm":
            cmd_sfm(args)
        elif step == "train":
            cmd_train(args)


if __name__ == "__main__":
    main()
