# docs/media

这里放**轻量素材**：截图、封面帧、字幕文件。总体积控制在 1 MB 以内。

## 视频不在这里

演示视频体积大，进 git 会让每次 clone 都多拉十几 MB，因此统一放到 GitHub Release 附件：

https://github.com/OriEra-engine/engine/releases/tag/media-v1

| 视频 | 附件名 | 体积 |
| --- | --- | --- |
| 官方演示（中文）54s | `oriera-official-demo.mp4` | 7.8 MB |
| 官方演示（英文字幕）54s | `oriera-official-demo-en.mp4` | 8.0 MB |
| 10-word-spirit 成片 42s | `demo.mp4` | 6.9 MB |

仓库里只保留封面帧（`*.jpg`，各约 24 KB），README 与示例页通过 Release 直链跳转。

## 新增视频的处理流程

1. 导出 mp4，用 `ffmpeg -ss <秒> -i in.mp4 -frames:v 1 -vf scale=1280:-2 -q:v 3 out.jpg` 抽一张封面，提交封面。
2. `gh release upload media-v1 out.mp4`（附件名不要带路径）。
3. 文档里写 Release 直链，不写仓库相对路径。
4. 如果换了 tag，记得同步改本文与各处引用。
