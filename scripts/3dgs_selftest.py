#!/usr/bin/env python3
"""合成「办公室」测试集:对 3DGS 管线做端到端自测(不依赖外部数据)。

生成一个带纹理的房间(地板/天花板/四面墙/桌子/显示器/柜),用针孔相机渲染(纯纹理、
无光照),有两种输出:

    照片集(带真值位姿 gt.json):
        python scripts/3dgs_selftest.py --out ./selftest/photos --views 60
        python scripts/3dgs_pipeline.py --photos ./selftest/photos --out ./selftest/run
    连续环拍视频(模拟手机绕办公室拍一圈;需要 opencv-python-headless):
        python scripts/3dgs_selftest.py --video ./selftest/walk.mp4 --seconds 20
        python scripts/3dgs_pipeline.py --video ./selftest/walk.mp4 --out ./selftest/run_video

**这是机械冒烟测试用的**:没有真实照片的曝光差异、运动模糊、镜面反射与镜头瑕疵。
自测通过说明 SfM → 训练 → PLY 这条链在本机跑得通,不代表真实场景的重建质量。
同一种子生成的数据逐次一致。
"""
from __future__ import annotations

import argparse
import json
import math
from pathlib import Path

import numpy as np
from PIL import Image, ImageDraw

ROOM = ((-3.0, 0.0, -2.5), (3.0, 2.8, 2.5))  # x/y/z 的下界与上界(米)
ROOM_CENTER = np.array([0.5, 1.0, -0.3])
DESK = np.array([0.6, 1.0, ROOM[0][2] + 1.1])


def make_texture(rng: np.random.Generator, base: np.ndarray, shapes: int, size: int = 1024) -> np.ndarray:
    """随机几何图形纹理:给 SIFT 提供丰富的角点与斑点。"""
    tex = np.empty((size, size, 3), np.float32)
    tex[:] = base
    for _ in range(shapes):
        color = rng.uniform(0.05, 0.95, 3).astype(np.float32)
        radius = int(rng.uniform(8, 90))
        cx, cy = rng.integers(0, size, 2)
        x0, x1 = max(0, cx - radius), min(size, cx + radius)
        y0, y1 = max(0, cy - radius), min(size, cy + radius)
        if x1 <= x0 or y1 <= y0:
            continue
        patch = tex[y0:y1, x0:x1]
        if rng.random() < 0.5:  # 圆
            yy, xx = np.mgrid[y0:y1, x0:x1]
            patch[(xx - cx) ** 2 + (yy - cy) ** 2 <= radius**2] = color
        elif rng.random() < 0.5:  # 矩形(细长的像线条/文字)
            height = max(2, int(radius * rng.uniform(0.15, 1.0)))
            width = max(2, int(radius * rng.uniform(0.15, 1.0)))
            patch[:height, :width] = color
        else:  # 文字行:一串短横
            for start in range(0, radius * 2, 9):
                length = min(int(rng.integers(3, 7)), radius * 2 - start)
                patch[0:3, start : start + length] = color
    tex += rng.normal(0, 0.02, tex.shape).astype(np.float32)
    return np.clip(tex, 0, 1)


class Face:
    """轴对齐矩形面:origin + 两条边向量;纹理坐标 = 点在两条边方向上的归一化投影。"""

    def __init__(self, name: str, origin, edge_u, edge_v, texture: np.ndarray):
        self.name = name
        self.origin = np.array(origin, np.float64)
        self.edge_u = np.array(edge_u, np.float64)
        self.edge_v = np.array(edge_v, np.float64)
        self.texture = texture
        normal = np.cross(self.edge_u, self.edge_v)
        self.normal = normal / np.linalg.norm(normal)
        self.corners = np.array(
            [self.origin, self.origin + self.edge_u, self.origin + self.edge_u + self.edge_v, self.origin + self.edge_v]
        )

    def transform(self, rotation: np.ndarray, position: np.ndarray) -> None:
        """把面搬到相机坐标系(旋转是正交矩阵,直接搬即可)。"""
        self.origin_cam = rotation @ (self.origin - position)
        self.u_cam, self.v_cam = rotation @ self.edge_u, rotation @ self.edge_v
        self.normal_cam = rotation @ self.normal
        self.corners_cam = (rotation @ (self.corners - position).T).T

    def sample(self, points_cam: np.ndarray) -> np.ndarray:
        rel = points_cam - self.origin_cam
        size = self.texture.shape[0]
        s = np.clip((rel @ self.u_cam / (self.u_cam @ self.u_cam) * size).astype(np.int64), 0, size - 1)
        t = np.clip((rel @ self.v_cam / (self.v_cam @ self.v_cam) * size).astype(np.int64), 0, size - 1)
        return self.texture[t, s]


def box_faces(prefix: str, center, size, textures: list[np.ndarray]) -> list[Face]:
    """长方体除底面外的五个面(底面贴地看不见)。"""
    (cx, cy, cz), (sx, sy, sz) = center, size
    x0, x1, y0, y1, z0, z1 = cx - sx / 2, cx + sx / 2, cy - sy / 2, cy + sy / 2, cz - sz / 2, cz + sz / 2
    lo, hi = ROOM
    if x0 < lo[0] or x1 > hi[0] or y0 < lo[1] or y1 > hi[1] or z0 < lo[2] or z1 > hi[2]:
        raise ValueError(f"{prefix} 超出房间")
    spec = [
        ("top", (x0, y1, z0), (sx, 0, 0), (0, 0, sz)),
        ("front", (x0, y0, z1), (sx, 0, 0), (0, sy, 0)),
        ("back", (x1, y0, z0), (-sx, 0, 0), (0, sy, 0)),
        ("left", (x0, y0, z0), (0, 0, sz), (0, sy, 0)),
        ("right", (x1, y0, z1), (0, 0, -sz), (0, sy, 0)),
    ]
    return [Face(f"{prefix}_{name}", origin, u, v, tex) for (name, origin, u, v), tex in zip(spec, textures)]


def clip_near(polygon: list[np.ndarray], near: float) -> list[np.ndarray]:
    """Sutherland–Hodgman:保留相机前方 z >= near 的部分。"""
    if len(polygon) == 0:
        return []
    out: list[np.ndarray] = []
    for prev, cur in zip([polygon[-1], *polygon[:-1]], polygon):
        prev_in, cur_in = prev[2] >= near, cur[2] >= near
        if cur_in:
            if not prev_in:
                out.append(prev + (cur - prev) * ((near - prev[2]) / (cur[2] - prev[2])))
            out.append(cur)
        elif prev_in:
            out.append(prev + (cur - prev) * ((near - prev[2]) / (cur[2] - prev[2])))
    return out


def look_at(eye: np.ndarray, target: np.ndarray) -> np.ndarray:
    """world → camera 旋转(OpenCV 约定:x 右、y 下、z 前)。"""
    forward = target - eye
    forward /= np.linalg.norm(forward)
    right = np.cross(forward, [0.0, 1.0, 0.0])
    right /= np.linalg.norm(right)
    down = np.cross(forward, right)
    return np.stack([right, down, forward])


def render(faces: list[Face], eye: np.ndarray, rotation: np.ndarray, K: np.ndarray, width: int, height: int):
    color = np.zeros((height, width, 3), np.float32)
    depth = np.full((height, width), np.inf, np.float32)
    inv_K = np.linalg.inv(K)
    for face in faces:
        face.transform(rotation, eye)
        polygon = clip_near(list(face.corners_cam), near=0.05)
        if len(polygon) < 3:
            continue
        projected = np.array([K[:2] @ (p / p[2]) for p in polygon])
        mask_image = Image.new("L", (width, height), 0)
        ImageDraw.Draw(mask_image).polygon([tuple(p) for p in projected], fill=255)
        ys, xs = np.nonzero(np.asarray(mask_image))
        if len(ys) == 0:
            continue
        rays = (inv_K @ np.stack([xs + 0.5, ys + 0.5, np.ones(len(xs))])).T
        distance = (face.normal_cam @ face.origin_cam) / (rays @ face.normal_cam)
        closer = distance < depth[ys, xs]
        ys, xs, distance = ys[closer], xs[closer], distance[closer]
        depth[ys, xs] = distance
        color[ys, xs] = face.sample(rays[closer] * distance[:, None])
    return np.clip(color, 0, 1)


def build_scene(rng: np.random.Generator) -> tuple[list[Face], list[tuple]]:
    """返回(面列表, 家具包围盒列表)。注意:随机数的消耗顺序决定纹理,改动须谨慎。"""
    lo, hi = ROOM
    room_w, room_h, room_d = hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]

    def tex(base, shapes=500):
        return make_texture(rng, np.array(base, np.float32), shapes)

    faces = [
        Face("floor", (lo[0], lo[1], lo[2]), (room_w, 0, 0), (0, 0, room_d), tex((0.35, 0.28, 0.22))),
        Face("ceiling", (lo[0], hi[1], lo[2]), (room_w, 0, 0), (0, 0, room_d), tex((0.85, 0.85, 0.82), 120)),
        Face("wall_xmin", (lo[0], lo[1], lo[2]), (0, 0, room_d), (0, room_h, 0), tex((0.75, 0.72, 0.65))),
        Face("wall_xmax", (hi[0], lo[1], hi[2]), (0, 0, -room_d), (0, room_h, 0), tex((0.65, 0.70, 0.75))),
        Face("wall_zmin", (hi[0], lo[1], lo[2]), (-room_w, 0, 0), (0, room_h, 0), tex((0.78, 0.68, 0.58))),
        Face("wall_zmax", (lo[0], lo[1], hi[2]), (room_w, 0, 0), (0, room_h, 0), tex((0.62, 0.72, 0.62))),
    ]
    wood = tex((0.42, 0.30, 0.18), 250)
    desk = (0.6, lo[1] + 0.375, lo[2] + 1.1, 1.8, 0.75, 0.85)
    cabinet = (hi[0] - 0.3, lo[1] + 0.9, hi[2] - 1.3, 0.6, 1.8, 1.0)
    faces += box_faces("desk", desk[:3], desk[3:], [tex((0.5, 0.38, 0.24), 300), wood, wood, wood, wood])
    screen = np.full((1024, 1024, 3), 0.92, np.float32)
    for line in range(60, 1000, 34):  # 屏幕上的「文档」:一行行文字块
        cursor = 60
        while cursor < 940:
            length = int(rng.integers(30, 150))
            screen[line : line + 16, cursor : min(cursor + length, 960)] = rng.uniform(0.05, 0.5, 3)
            cursor += length + 14
    faces += box_faces(
        "monitor", (0.6, lo[1] + 0.75 + 0.25, lo[2] + 1.0), (0.9, 0.5, 0.05),
        [tex((0.15, 0.15, 0.17), 60), np.ascontiguousarray(screen), tex((0.15, 0.15, 0.17), 60),
         tex((0.15, 0.15, 0.17), 60), tex((0.15, 0.15, 0.17), 60)],
    )
    faces += box_faces("cabinet", cabinet[:3], cabinet[3:], [tex((0.3, 0.4, 0.5), 200)] * 5)
    return faces, [desk, cabinet]


def place(eye: np.ndarray, furniture: list[tuple]) -> np.ndarray:
    """机位不进家具(外扩 0.25m)、不贴墙:落进去就沿水平方向推向房间中心。"""
    lo, hi = ROOM
    for cx, cy, cz, sx, sy, sz in furniture:
        inside = (
            abs(eye[0] - cx) < sx / 2 + 0.25
            and abs(eye[2] - cz) < sz / 2 + 0.25
            and eye[1] < cy + sy / 2 + 0.25
        )
        if inside:
            flat = np.array([ROOM_CENTER[0] - eye[0], 0.0, ROOM_CENTER[2] - eye[2]])
            eye = eye + flat / max(np.linalg.norm(flat), 1e-6) * 0.6
    return np.clip(eye, np.array(lo) + 0.35, np.array(hi) - 0.35)


def write_photos(args, faces: list[Face], furniture: list[tuple], K: np.ndarray) -> None:
    out = Path(args.out).resolve()
    out.mkdir(parents=True, exist_ok=True)
    gt = {"width": args.width, "height": args.height, "K": K.tolist(), "views": []}
    for index in range(args.views):
        # 机位:三圈不同半径/高度,朝向在「看桌子」与「看四周」之间交替,保证相邻视角有重叠。
        ring = index % 3
        angle = 2 * math.pi * (index // 3) / math.ceil(args.views / 3) + ring * 0.5
        radius = (2.1, 1.5, 2.4)[ring]
        eye = np.array([0.5 + radius * math.sin(angle), (1.35, 1.7, 1.45)[ring], -0.3 + radius * 0.7 * math.cos(angle)])
        eye = place(eye, furniture)
        target = DESK if index % 2 == 0 else eye + np.array([math.sin(angle + 0.9), -0.15, -math.cos(angle + 0.9)])
        rotation = look_at(eye, target)
        image = render(faces, eye, rotation, K, args.width, args.height)
        name = f"view_{index:03d}.jpg"
        Image.fromarray((image * 255).round().astype(np.uint8)).save(out / name, quality=92)
        view = np.eye(4)
        view[:3, :3], view[:3, 3] = rotation, -rotation @ eye
        gt["views"].append({"name": name, "w2c": view.tolist()})
    (out / "gt.json").write_text(json.dumps(gt, indent=2), encoding="utf-8")
    print(f"wrote {args.views} views + gt.json to {out} ({len(faces)} faces, seed {args.seed})")


def write_walk_video(args, faces: list[Face], furniture: list[tuple], K: np.ndarray, rng: np.random.Generator) -> None:
    """绕房间一圈的连续镜头:前 45% 看着桌子走,随后平滑转到看行进方向(补拍四周的墙)。"""
    import cv2

    video = Path(args.video).resolve()
    video.parent.mkdir(parents=True, exist_ok=True)
    count = int(args.seconds * args.fps)
    writer = cv2.VideoWriter(str(video), cv2.VideoWriter_fourcc(*"mp4v"), args.fps, (args.width, args.height))
    if not writer.isOpened():
        raise SystemExit("OpenCV 建不出 MP4 编码器(需要 opencv-python-headless 自带的 FFmpeg)。")
    for frame in range(count):
        t = frame / (count - 1)
        angle = 2 * math.pi * t - 0.6
        radius = 1.7 + 0.35 * math.sin(2 * angle)
        eye = place(
            np.array([0.5 + radius * math.sin(angle), 1.45 + 0.2 * math.sin(3 * angle), -0.3 + 0.75 * radius * math.cos(angle)]),
            furniture,
        )
        ahead = eye + 0.5 * np.array([math.cos(angle), 0.05, -0.75 * math.sin(angle)])
        blend = min(max((t - 0.45) / 0.15, 0.0), 1.0)
        blend = blend * blend * (3 - 2 * blend)
        target = (1 - blend) * DESK + blend * ahead
        image = render(faces, eye, look_at(eye, target), K, args.width, args.height)
        image = np.clip(image + rng.normal(0, 0.012, image.shape).astype(np.float32), 0, 1)
        writer.write((image[..., ::-1] * 255).round().astype(np.uint8))
    writer.release()
    print(f"wrote {count} frames ({args.seconds}s @ {args.fps}fps) to {video} ({len(faces)} faces, seed {args.seed})")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--out", help="照片输出目录(照片 + gt.json)")
    parser.add_argument("--video", help="输出连续环拍视频(MP4)")
    parser.add_argument("--views", type=int, default=60)
    parser.add_argument("--seconds", type=float, default=20, help="视频时长(秒)")
    parser.add_argument("--fps", type=float, default=20, help="视频帧率")
    parser.add_argument("--width", type=int, default=800)
    parser.add_argument("--height", type=int, default=600)
    parser.add_argument("--seed", type=int, default=7)
    args = parser.parse_args()
    if not args.out and not args.video:
        parser.error("需要 --out(照片集)或 --video(环拍视频)之一")

    rng = np.random.default_rng(args.seed)
    faces, furniture = build_scene(rng)
    fx = 0.9 * args.width
    K = np.array([[fx, 0, args.width / 2], [0, fx, args.height / 2], [0, 0, 1]])
    if args.video:
        write_walk_video(args, faces, furniture, K, rng)
    else:
        write_photos(args, faces, furniture, K)


if __name__ == "__main__":
    main()
