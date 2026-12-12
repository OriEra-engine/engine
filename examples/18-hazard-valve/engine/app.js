/* OriEra 18-hazard-valve · 纯回放器（所有判定数字来自 rows，页面不重算） */
(function () {
  'use strict';

  // ---------- 状态 ----------
  var data = null, meta = null, summary = null, rows = [];
  var isS3 = false; // 场景 3：加氯间换瓶（chlorine-room）
  var idx = 0;
  var playing = false;
  var speed = 1;
  var rafId = null;
  var lastTs = 0;
  var acc = 0;
  var TPS = 60; // 回放速率：60 tick/s

  var $ = function (id) { return document.getElementById(id); };

  // 采样点世界坐标（x, z）；浓度值仍读 rows.conc
  var SAMPLE_POS = [
    [0.16, 0.72],
    [0.36, 0.68],
    [0.58, 0.62]
  ];
  // 机械臂基座（x, z）
  var ARM_BASE = [0.02, 0.06];

  // ---------- 工具 ----------
  function fmt(n, digits) {
    if (!isFinite(n)) return '--';
    return n.toFixed(digits == null ? 2 : digits);
  }

  function prand(n) {
    var x = Math.sin(n * 127.1 + 311.7) * 43758.5453;
    return x - Math.floor(x);
  }

  function maxConc(conc) {
    var m = 0, mi = 0;
    for (var i = 0; i < conc.length; i++) {
      if (conc[i] > m) { m = conc[i]; mi = i; }
    }
    return { value: m, index: mi };
  }

  // ---------- 画布 ----------
  var canvas = $('scene');
  var ctx = canvas.getContext('2d');

  var WORLD = { x: 0.78, z: 0.85 };
  var PAD = { l: 48, r: 30, t: 26, b: 34 };

  function canvasSize() {
    var dpr = window.devicePixelRatio || 1;
    var w = canvas.clientWidth, h = canvas.clientHeight;
    if (canvas.width !== Math.round(w * dpr) || canvas.height !== Math.round(h * dpr)) {
      canvas.width = Math.round(w * dpr);
      canvas.height = Math.round(h * dpr);
    }
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    return { w: w, h: h };
  }

  function toScreen(x, z, size) {
    var sx = PAD.l + (x / WORLD.x) * (size.w - PAD.l - PAD.r);
    var sy = size.h - PAD.b - (z / WORLD.z) * (size.h - PAD.t - PAD.b);
    return [sx, sy];
  }

  function drawGrid(size) {
    ctx.fillStyle = '#0e1317';
    ctx.fillRect(0, 0, size.w, size.h);
    ctx.strokeStyle = 'rgba(90,120,140,0.10)';
    ctx.lineWidth = 1;
    for (var gx = 0; gx <= WORLD.x; gx += 0.1) {
      var a = toScreen(gx, 0, size);
      var b = toScreen(gx, WORLD.z, size);
      ctx.beginPath(); ctx.moveTo(a[0], a[1]); ctx.lineTo(b[0], b[1]); ctx.stroke();
    }
    for (var gz = 0; gz <= WORLD.z; gz += 0.1) {
      var c = toScreen(0, gz, size);
      var d = toScreen(WORLD.x, gz, size);
      ctx.beginPath(); ctx.moveTo(c[0], c[1]); ctx.lineTo(d[0], d[1]); ctx.stroke();
    }
  }

  function drawGround(size) {
    var y0 = toScreen(0, 0, size)[1];
    ctx.strokeStyle = '#3a4750';
    ctx.lineWidth = 3;
    ctx.beginPath();
    ctx.moveTo(PAD.l, y0);
    ctx.lineTo(size.w - PAD.r, y0);
    ctx.stroke();
  }

  function drawSafeZone(size) {
    if (!meta) return;
    var p = meta.safe_pos, clear = meta.safe_clearance;
    var s = toScreen(p[0], p[2], size);
    var r = (clear / WORLD.x) * (size.w - PAD.l - PAD.r);
    ctx.setLineDash([5, 5]);
    ctx.strokeStyle = 'rgba(63,185,111,0.35)';
    ctx.lineWidth = 1;
    ctx.beginPath(); ctx.arc(s[0], s[1], r, 0, Math.PI * 2); ctx.stroke();
    ctx.setLineDash([]);
    ctx.strokeStyle = 'rgba(63,185,111,0.8)';
    ctx.beginPath();
    ctx.moveTo(s[0] - 7, s[1]); ctx.lineTo(s[0] + 7, s[1]);
    ctx.moveTo(s[0], s[1] - 7); ctx.lineTo(s[0], s[1] + 7);
    ctx.stroke();
    ctx.fillStyle = 'rgba(63,185,111,0.7)';
    ctx.font = '11px ui-monospace, Menlo, monospace';
    ctx.fillText('安全位', s[0] + 10, s[1] - 10);
  }

  function drawSamples(row, size) {
    var isL2s = meta && meta.scene === 'leak2';
    var tol = isL2s ? meta.thr_ctrl_ppm : meta.conc_tol;
    for (var i = 0; i < SAMPLE_POS.length; i++) {
      var pos = SAMPLE_POS[i];
      // 画布上三个点由上到下排列；场景 2 的层序是 低/中/高，所以点 1 对应高区
      var li = isL2s ? 2 - i : i;
      var c = isL2s ? row.concPpm[li] : row.conc[i];
      var s = toScreen(pos[0], pos[1], size);
      var over = c > tol;
      var base = over ? '229,83,75' : '63,185,111';
      var halo = 14 + Math.min(c / tol, 14) * (isL2s ? 5.5 : 3.2);
      var grad = ctx.createRadialGradient(s[0], s[1], 2, s[0], s[1], halo);
      grad.addColorStop(0, 'rgba(' + base + ',0.55)');
      grad.addColorStop(1, 'rgba(' + base + ',0)');
      ctx.fillStyle = grad;
      ctx.beginPath(); ctx.arc(s[0], s[1], halo, 0, Math.PI * 2); ctx.fill();
      ctx.fillStyle = 'rgb(' + base + ')';
      ctx.beginPath(); ctx.arc(s[0], s[1], 5, 0, Math.PI * 2); ctx.fill();
      ctx.fillStyle = '#d8e0e8';
      ctx.font = '11px ui-monospace, Menlo, monospace';
      ctx.fillText(isL2s ? LAYER_NAME[li] + ' ' + fmt(c, 2) + ' ppm'
                         : (i + 1) + '号 ' + fmt(c, 3), s[0] + 10, s[1] + 4);
    }
  }

  function drawValve(row, size) {
    var wc = meta.wheel_center, wr = meta.wheel_radius;
    var s = toScreen(wc[0], wc[2], size);
    var R = (wr / WORLD.x) * (size.w - PAD.l - PAD.r);

    // 右侧管路
    var pipeY = s[1];
    ctx.strokeStyle = '#6b7d8a';
    ctx.lineWidth = 12;
    ctx.beginPath();
    ctx.moveTo(size.w - PAD.r, pipeY);
    ctx.lineTo(s[0] + R + 6, pipeY);
    ctx.stroke();

    // 阀体
    ctx.fillStyle = '#222b32';
    ctx.strokeStyle = '#6b7d8a';
    ctx.lineWidth = 1.5;
    ctx.beginPath();
    ctx.roundRect(s[0] - R - 8, pipeY - R - 6, (R + 8) * 2, (R + 6) * 2, 5);
    ctx.fill(); ctx.stroke();

    // 手轮（随开度转动）
    var rot = (row.open * Math.PI) / 180;
    ctx.save();
    ctx.translate(s[0], s[1]);
    ctx.rotate(rot);
    ctx.strokeStyle = '#c3cfd8';
    ctx.lineWidth = 3;
    ctx.beginPath(); ctx.arc(0, 0, R, 0, Math.PI * 2); ctx.stroke();
    ctx.lineWidth = 2;
    for (var sp = 0; sp < 4; sp++) {
      ctx.rotate(Math.PI / 2);
      ctx.beginPath(); ctx.moveTo(0, 0); ctx.lineTo(R, 0); ctx.stroke();
    }
    ctx.fillStyle = '#c3cfd8';
    ctx.beginPath(); ctx.arc(0, 0, 4, 0, Math.PI * 2); ctx.fill();
    ctx.restore();

    // 轮缘刻度
    ctx.strokeStyle = 'rgba(195,207,216,0.5)';
    ctx.lineWidth = 1;
    for (var t = 0; t < 12; t++) {
      var a = (t / 12) * Math.PI * 2;
      ctx.beginPath();
      ctx.moveTo(s[0] + Math.cos(a) * (R - 3), s[1] + Math.sin(a) * (R - 3));
      ctx.lineTo(s[0] + Math.cos(a) * R, s[1] + Math.sin(a) * R);
      ctx.stroke();
    }
  }

  function drawLeak(row, size) {
    var wc = meta.wheel_center;
    var s = toScreen(wc[0], wc[2], size);
    var intensity = Math.max(0, Math.min(1, row.flow / meta.q_rated));
    if (intensity < 0.02) return;

    // 喷射锥
    var grad = ctx.createLinearGradient(s[0], s[1], s[0] - 150, s[1]);
    grad.addColorStop(0, 'rgba(229,83,75,' + (0.35 * intensity) + ')');
    grad.addColorStop(1, 'rgba(229,83,75,0)');
    ctx.fillStyle = grad;
    ctx.beginPath();
    ctx.moveTo(s[0] - 6, s[1] - 8);
    ctx.lineTo(s[0] - 150, s[1] - 34);
    ctx.lineTo(s[0] - 150, s[1] + 34);
    ctx.lineTo(s[0] - 6, s[1] + 8);
    ctx.closePath();
    ctx.fill();

    // 确定性粒子（拖动时间轴不抖动）
    var n = Math.round(16 * intensity);
    for (var i = 0; i < n; i++) {
      var r1 = prand(row.tick * 31 + i);
      var r2 = prand(row.tick * 57 + i * 3);
      var r3 = prand(row.tick * 13 + i * 7);
      var dist = 30 + r1 * 120;
      var dy = (r2 - 0.5) * 50;
      ctx.fillStyle = 'rgba(229,83,75,' + (0.5 * intensity * (0.4 + r3 * 0.6)) + ')';
      ctx.beginPath();
      ctx.arc(s[0] - dist, s[1] + dy, 2 + r3 * 2, 0, Math.PI * 2);
      ctx.fill();
    }
  }

  // 场景 2 的附属件：支路手轮、风机按钮、支路泄漏锥。
  // 注意：画面是 x-z 压平示意图（y 轴不显示），支路阀在 y=+0.26，这里只标位置。
  function drawScene2Aux(row, size) {
    var bc = meta.branch_center, br = meta.branch_radius;
    var s = toScreen(bc[0], bc[2], size);
    var R = (br / WORLD.x) * (size.w - PAD.l - PAD.r);
    ctx.strokeStyle = '#8fa3b3';
    ctx.lineWidth = 2.5;
    ctx.beginPath(); ctx.arc(s[0], s[1], R, 0, Math.PI * 2); ctx.stroke();
    ctx.lineWidth = 1.5;
    ctx.save();
    ctx.translate(s[0], s[1]);
    ctx.rotate((row.openB * Math.PI) / 180);
    for (var sp = 0; sp < 3; sp++) {
      ctx.rotate((Math.PI * 2) / 3);
      ctx.beginPath(); ctx.moveTo(0, 0); ctx.lineTo(R, 0); ctx.stroke();
    }
    ctx.restore();
    ctx.fillStyle = 'rgba(200,214,226,0.85)';
    ctx.font = '11px ui-monospace, Menlo, monospace';
    ctx.fillText('支路阀 ' + fmt(row.openB, 1) + '°', s[0] - R, s[1] - R - 8);

    // 风机按钮
    var sw = meta.switch_pos;
    var p = toScreen(sw[0], sw[2], size);
    ctx.fillStyle = row.fan ? 'rgba(63,185,111,0.85)' : 'rgba(120,132,146,0.85)';
    ctx.strokeStyle = '#c3cfd8';
    ctx.beginPath(); ctx.rect(p[0] - 9, p[1] - 6, 18, 12); ctx.fill(); ctx.stroke();
    ctx.fillStyle = row.fan ? '#4ade80' : '#7f8ea3';
    ctx.font = '11px ui-monospace, Menlo, monospace';
    ctx.fillText(row.fan ? '风机 转' : '风机 停', p[0] + 14, p[1] + 4);

    // 支路泄漏锥：朝房间内侧（左上方、采样点方向）扩散，避免被主阀体挡住
    var inten = Math.max(0, Math.min(1, row.flowBranch / meta.q_rated));
    if (inten > 0.02) {
      var a0 = 0.16 + 0.42 * inten;
      var g = ctx.createLinearGradient(s[0], s[1], s[0] - 96, s[1] - 78);
      g.addColorStop(0, 'rgba(229,83,75,' + a0 + ')');
      g.addColorStop(1, 'rgba(229,83,75,0)');
      ctx.fillStyle = g;
      ctx.beginPath();
      ctx.moveTo(s[0] - 3, s[1] - 7);
      ctx.lineTo(s[0] - 96, s[1] - 46);
      ctx.lineTo(s[0] - 78, s[1] - 96);
      ctx.lineTo(s[0] + 4, s[1] + 4);
      ctx.closePath(); ctx.fill();
      ctx.fillStyle = 'rgba(233,120,110,0.9)';
      ctx.font = '11px ui-monospace, Menlo, monospace';
      ctx.fillText('支路泄漏 ' + fmt(row.flowBranch * 1000, 2) + ' L/s（额定 ' + fmt(meta.q_rated * 1000, 1) + '）', 16, 40);
    }
    // 页面是 x-z 压平示意图：支路阀的世界 y=+0.26 不显示
    ctx.fillStyle = 'rgba(150,164,178,0.75)';
    ctx.font = '10px ui-monospace, Menlo, monospace';
    ctx.fillText('（x-z 压平：支路阀 y=+' + fmt(meta.branch_center[1], 2) + ' 未显示）', 16, 24);
  }

  function drawArm(row, size) {
    var l1 = meta.l1, l2 = meta.l2, wrist = meta.wrist;
    var a1 = row.arm[1], a2 = row.arm[2];

    var b = toScreen(ARM_BASE[0], ARM_BASE[1], size);
    var p1x = ARM_BASE[0] + l1 * Math.cos(a1);
    var p1z = ARM_BASE[1] + l1 * Math.sin(a1);
    var p2x = p1x + l2 * Math.cos(a1 + a2);
    var p2z = p1z + l2 * Math.sin(a1 + a2);
    var j1 = toScreen(p1x, p1z, size);
    var j2 = toScreen(p2x, p2z, size);
    var ee = toScreen(row.ee[0], row.ee[2], size);

    // 基座
    ctx.fillStyle = '#2c3740';
    ctx.strokeStyle = '#5b6b78';
    ctx.lineWidth = 1.5;
    ctx.fillRect(b[0] - 12, b[1] - 10, 24, 10);
    ctx.strokeRect(b[0] - 12, b[1] - 10, 24, 10);

    // 连杆
    ctx.strokeStyle = '#7d8e9c';
    ctx.lineWidth = 9;
    ctx.lineCap = 'round';
    ctx.beginPath(); ctx.moveTo(b[0], b[1] - 10); ctx.lineTo(j1[0], j1[1]); ctx.stroke();
    ctx.beginPath(); ctx.moveTo(j1[0], j1[1]); ctx.lineTo(j2[0], j2[1]); ctx.stroke();

    // 腕部
    ctx.strokeStyle = '#7d8e9c';
    ctx.lineWidth = 5;
    ctx.beginPath(); ctx.moveTo(j2[0], j2[1]); ctx.lineTo(ee[0], ee[1]); ctx.stroke();

    // 关节
    ctx.fillStyle = '#c3cfd8';
    [[b[0], b[1] - 10], j1, j2].forEach(function (p) {
      ctx.beginPath(); ctx.arc(p[0], p[1], 6, 0, Math.PI * 2); ctx.fill();
    });

    // 夹爪
    var dx = ee[0] - j2[0], dy = ee[1] - j2[1];
    var len = Math.hypot(dx, dy) || 1;
    var nx = -dy / len, ny = dx / len;
    var spread = row.grip ? 4 : 10;
    ctx.strokeStyle = '#5aa9e6';
    ctx.lineWidth = 3;
    ctx.beginPath();
    ctx.moveTo(ee[0] + nx * spread, ee[1] + ny * spread);
    ctx.lineTo(ee[0], ee[1]);
    ctx.moveTo(ee[0] - nx * spread, ee[1] - ny * spread);
    ctx.lineTo(ee[0], ee[1]);
    ctx.stroke();
    ctx.fillStyle = '#5aa9e6';
    ctx.beginPath(); ctx.arc(ee[0], ee[1], 4.5, 0, Math.PI * 2); ctx.fill();
  }

  // ---------- 场景 3：加氯间换瓶（俯视平面 6 × 4 m） ----------
  // 房间 x∈[0,6] 向右、z∈[0,4] 向下；门外开关在西墙外 x=-0.75。
  // 四周留 ≥24 px 内边距，标签不被画布边框裁掉。
  var PLAN = { xmin: -1.7, xmax: 6.9, zmin: -0.8, zmax: 4.7 };
  var PLAN_PAD = { l: 64, r: 64, t: 36, b: 40 };

  function planToScreen(x, z, size) {
    var sx = PLAN_PAD.l + (x - PLAN.xmin) / (PLAN.xmax - PLAN.xmin) *
      (size.w - PLAN_PAD.l - PLAN_PAD.r);
    var sy = PLAN_PAD.t + (z - PLAN.zmin) / (PLAN.zmax - PLAN.zmin) *
      (size.h - PLAN_PAD.t - PLAN_PAD.b);
    return [sx, sy];
  }

  function planScaleX(size) { return (size.w - PLAN_PAD.l - PLAN_PAD.r) / (PLAN.xmax - PLAN.xmin); }
  function planScaleZ(size) { return (size.h - PLAN_PAD.t - PLAN_PAD.b) / (PLAN.zmax - PLAN.zmin); }

  function planRoundRect(x, y, w, h, r) {
    ctx.beginPath();
    if (ctx.roundRect) { ctx.roundRect(x, y, w, h, r); return; }
    ctx.rect(x, y, w, h);
  }

  function drawScene3Grid(size) {
    ctx.strokeStyle = 'rgba(90,120,140,0.10)';
    ctx.lineWidth = 1;
    for (var gx = 0; gx <= 6; gx += 1) {
      var a = planToScreen(gx, 0, size), b = planToScreen(gx, 4, size);
      ctx.beginPath(); ctx.moveTo(a[0], a[1]); ctx.lineTo(b[0], b[1]); ctx.stroke();
    }
    for (var gz = 0; gz <= 4; gz += 1) {
      var c = planToScreen(0, gz, size), d = planToScreen(6, gz, size);
      ctx.beginPath(); ctx.moveTo(c[0], c[1]); ctx.lineTo(d[0], d[1]); ctx.stroke();
    }
  }

  function drawScene3(row, size) {
    ctx.fillStyle = '#0e1317';
    ctx.fillRect(0, 0, size.w, size.h);
    drawScene3Grid(size);

    var r0 = planToScreen(0, 0, size), r1 = planToScreen(6, 4, size);
    var rw = r1[0] - r0[0], rh = r1[1] - r0[1];

    // 室内浅色底
    ctx.fillStyle = '#1b262e';
    ctx.fillRect(r0[0], r0[1], rw, rh);

    // 标题与房间参数
    ctx.fillStyle = '#9fb2c2';
    ctx.font = '11px -apple-system, "PingFang SC", sans-serif';
    ctx.textAlign = 'start';
    ctx.fillText('加氯间 6.0 × 4.0 m · 容积 84 m³ · 换气 10 次/h', r0[0], r0[1] - 12);

    // 墙体 2.5 px 亮线；西墙门洞 z∈[1.1,1.9]
    var dTop = planToScreen(0, 1.1, size), dBot = planToScreen(0, 1.9, size);
    ctx.strokeStyle = '#c3cfd8';
    ctx.lineWidth = 2.5;
    ctx.beginPath();
    ctx.moveTo(r0[0], r0[1]); ctx.lineTo(r1[0], r0[1]);
    ctx.lineTo(r1[0], r1[1]); ctx.lineTo(r0[0], r1[1]);
    ctx.stroke();
    ctx.beginPath();
    ctx.moveTo(r0[0], r0[1]); ctx.lineTo(r0[0], dTop[1]);
    ctx.moveTo(r0[0], dBot[1]); ctx.lineTo(r0[0], r1[1]);
    ctx.stroke();

    // 门扇外开示意 + 门标签
    ctx.strokeStyle = '#8fa3b3';
    ctx.lineWidth = 2;
    ctx.beginPath();
    ctx.moveTo(r0[0], dBot[1]);
    ctx.lineTo(r0[0] - 26, (dTop[1] + dBot[1]) / 2);
    ctx.stroke();
    ctx.fillStyle = '#c8d4de';
    ctx.font = '10px -apple-system, "PingFang SC", sans-serif';
    ctx.textAlign = 'start';
    ctx.fillText('门（通室外）', r0[0] + 12, (dTop[1] + dBot[1]) / 2 + 3);

    // 室外急停 / 风机开关（西墙外）
    var sw = planToScreen(-0.75, 1.9, size);
    ctx.fillStyle = row.absorber ? 'rgba(63,185,111,0.85)' : 'rgba(120,132,146,0.85)';
    ctx.strokeStyle = '#c3cfd8';
    ctx.lineWidth = 1.5;
    planRoundRect(sw[0] - 12, sw[1] - 8, 24, 16, 3);
    ctx.fill(); ctx.stroke();
    ctx.fillStyle = row.absorber ? '#08111a' : '#1a2127';
    ctx.font = '10px ui-monospace, Menlo, monospace';
    ctx.textAlign = 'center';
    ctx.fillText(row.absorber ? '开' : '关', sw[0], sw[1] + 4);
    ctx.fillStyle = '#9fb2c2';
    ctx.font = '10px -apple-system, "PingFang SC", sans-serif';
    ctx.fillText('室外急停/风机开关', sw[0], sw[1] - 14);

    // 液氯瓶（卧式胶囊，中心 (1.7,2.0)，长约 2.0 m，直径 0.824 m）
    var cy = planToScreen(1.7, 2.0, size);
    var cLen = 2.0 * planScaleX(size);
    var cDia = 0.824 * planScaleZ(size);
    ctx.fillStyle = '#3a4a56';
    ctx.strokeStyle = '#c3cfd8';
    ctx.lineWidth = 1.5;
    planRoundRect(cy[0] - cLen / 2, cy[1] - cDia / 2, cLen, cDia, cDia / 2);
    ctx.fill(); ctx.stroke();
    ctx.fillStyle = '#e6eef4';
    ctx.font = '10px -apple-system, "PingFang SC", sans-serif';
    ctx.textAlign = 'center';
    ctx.fillText('液氯瓶 1000 kg / 800 L', cy[0], cy[1] + cDia / 2 + 15);
    ctx.fillStyle = '#9fb2c2';
    ctx.fillText('Φ824 mm · 2.0 MPa · 卧式', cy[0], cy[1] + cDia / 2 + 30);

    // 主阀 (2.55,2.0)
    var mv = planToScreen(2.55, 2.0, size);
    ctx.fillStyle = '#222b32';
    ctx.strokeStyle = '#c3cfd8';
    ctx.lineWidth = 1.5;
    ctx.beginPath(); ctx.arc(mv[0], mv[1], 7, 0, Math.PI * 2); ctx.fill(); ctx.stroke();
    ctx.fillStyle = '#c3cfd8';
    ctx.beginPath(); ctx.arc(mv[0], mv[1], 2.5, 0, Math.PI * 2); ctx.fill();
    ctx.fillStyle = '#c8d4de';
    ctx.font = '10px -apple-system, "PingFang SC", sans-serif';
    ctx.textAlign = 'end';
    ctx.fillText('主阀 ' + fmt(row.main_deg, 1) + '°', mv[0] - 10, mv[1] - 12);

    // 轭钳阀 (3.0,2.0)，含铅垫
    var yv = planToScreen(3.0, 2.0, size);
    ctx.strokeStyle = row.yoke_on ? '#5aa9e6' : '#7f8ea3';
    ctx.lineWidth = 2.5;
    ctx.beginPath(); ctx.arc(yv[0], yv[1], 7, 0, Math.PI * 2); ctx.stroke();
    ctx.fillStyle = '#9aa7b4'; // 铅垫
    ctx.fillRect(yv[0] - 3, yv[1] - 3, 6, 6);
    ctx.fillStyle = '#c8d4de';
    ctx.font = '10px -apple-system, "PingFang SC", sans-serif';
    ctx.textAlign = 'start';
    ctx.fillText('轭钳阀（含铅垫）', yv[0] + 12, yv[1] + 4);

    // 泄漏羽流：铅垫微漏（琥珀小股）/ 主阀对外大喷（红锥）
    if (row.leak !== 'none') {
      var inten = Math.max(0, Math.min(1, row.q_mg_s / meta.q_blow_mg_s));
      var src = planToScreen(3.0, 2.0, size);
      if (row.leak === 'blow') {
        var g2 = ctx.createLinearGradient(src[0], src[1], src[0] + 160, src[1] + 30);
        g2.addColorStop(0, 'rgba(229,83,75,' + (0.40 * inten) + ')');
        g2.addColorStop(1, 'rgba(229,83,75,0)');
        ctx.fillStyle = g2;
        ctx.beginPath();
        ctx.moveTo(src[0] - 3, src[1] - 7);
        ctx.lineTo(src[0] + 160, src[1] - 44);
        ctx.lineTo(src[0] + 132, src[1] + 54);
        ctx.lineTo(src[0] + 3, src[1] + 7);
        ctx.closePath(); ctx.fill();
        var halo = 24 + 40 * inten;
        var grad = ctx.createRadialGradient(src[0], src[1], 2, src[0], src[1], halo);
        grad.addColorStop(0, 'rgba(229,83,75,' + (0.45 * inten) + ')');
        grad.addColorStop(1, 'rgba(229,83,75,0)');
        ctx.fillStyle = grad;
        ctx.beginPath(); ctx.arc(src[0], src[1], halo, 0, Math.PI * 2); ctx.fill();
      } else {
        var haloP = 14 + 18 * inten;
        var gradP = ctx.createRadialGradient(src[0], src[1], 2, src[0], src[1], haloP);
        gradP.addColorStop(0, 'rgba(233,161,59,' + (0.5 * inten) + ')');
        gradP.addColorStop(1, 'rgba(233,161,59,0)');
        ctx.fillStyle = gradP;
        ctx.beginPath(); ctx.arc(src[0], src[1], haloP, 0, Math.PI * 2); ctx.fill();
      }
    }

    // 漏氯吸收装置 (5.3,3.3)
    var ab = planToScreen(5.3, 3.3, size);
    var aw = 0.95 * planScaleX(size), ah = 0.7 * planScaleZ(size);
    ctx.fillStyle = row.absorber ? 'rgba(63,185,111,0.28)' : 'rgba(120,132,146,0.15)';
    ctx.strokeStyle = row.absorber ? '#3fb96f' : '#5b6b78';
    ctx.lineWidth = 1.5;
    planRoundRect(ab[0] - aw / 2, ab[1] - ah / 2, aw, ah, 4);
    ctx.fill(); ctx.stroke();
    ctx.fillStyle = row.absorber ? '#4ade80' : '#7f8ea3';
    ctx.font = '10px -apple-system, "PingFang SC", sans-serif';
    ctx.textAlign = 'center';
    ctx.fillText('漏氯吸收装置', ab[0], ab[1] - ah / 2 - 8);
    ctx.fillStyle = '#9fb2c2';
    ctx.fillText(row.absorber ? '运行' : '停机', ab[0], ab[1] + 4);

    // 探测器 (4.5,1.2)，低区 0.3 m
    var dt = planToScreen(4.5, 1.2, size);
    ctx.fillStyle = '#e8a33d';
    ctx.beginPath(); ctx.arc(dt[0], dt[1], 5, 0, Math.PI * 2); ctx.fill();
    ctx.strokeStyle = '#c3cfd8'; ctx.lineWidth = 1; ctx.stroke();
    var detTxt = row.det_over ? '>10' : fmt(row.det_ppm, 2);
    ctx.fillStyle = '#d8e0e8';
    ctx.font = '10px -apple-system, "PingFang SC", sans-serif';
    ctx.textAlign = 'start';
    ctx.fillText('探测器（低区 0.3 m） ' + detTxt + ' ppm', dt[0] + 11, dt[1] + 4);

    // 机械臂末端（row.arm；库内蓝 / 库外橙）
    var arm = planToScreen(row.arm[0], row.arm[1], size);
    var base = planToScreen(0.25, 1.5, size);
    ctx.strokeStyle = row.inside ? '#5aa9e6' : '#e8a33d';
    ctx.lineWidth = 3; ctx.lineCap = 'round';
    ctx.beginPath(); ctx.moveTo(base[0], base[1]); ctx.lineTo(arm[0], arm[1]); ctx.stroke();
    ctx.fillStyle = '#2c3740';
    ctx.strokeStyle = '#5b6b78';
    ctx.lineWidth = 1.5;
    ctx.fillRect(base[0] - 7, base[1] - 5, 14, 7);
    ctx.strokeRect(base[0] - 7, base[1] - 5, 14, 7);
    ctx.fillStyle = row.inside ? '#5aa9e6' : '#e8a33d';
    ctx.beginPath(); ctx.arc(arm[0], arm[1], 6, 0, Math.PI * 2); ctx.fill();
    ctx.fillStyle = '#08111a';
    ctx.beginPath(); ctx.arc(arm[0], arm[1], 2.5, 0, Math.PI * 2); ctx.fill();
    ctx.fillStyle = row.inside ? '#5aa9e6' : '#e8a33d';
    ctx.font = '10px -apple-system, "PingFang SC", sans-serif';
    ctx.textAlign = 'end';
    ctx.fillText('机械臂末端 · ' + (row.inside ? '库内' : '库外'), arm[0] - 10, arm[1] + 20);
    ctx.textAlign = 'start';
  }

  function draw() {
    if (!rows.length) return;
    var row = rows[idx];
    var size = canvasSize();
    if (isS3) { drawScene3(row, size); return; }
    drawGrid(size);
    drawSafeZone(size);
    drawSamples(row, size);
    drawValve(row, size);
    if (meta && meta.scene === 'leak2') drawScene2Aux(row, size);
    drawLeak(row, size);
    drawArm(row, size);
    drawGround(size);
  }

  // ---------- 渲染到 DOM ----------
  function setChip(id, ok) {
    var el = $(id);
    el.classList.toggle('ok', ok);
    el.classList.toggle('fail', !ok);
  }

  // 场景 2 的三层浓度条：对数轴 0.05–30 ppm，三条标准线（内控/STEL/IDLH）常驻。
  var LAYER_NAME = ['低区', '中区', '高区'];
  var LOG_LO = 0.05;
  var LOG_HI = 30;
  function ppmToPct(v) {
    if (!(v > 0)) return 0;
    var t = (Math.log(Math.max(v, LOG_LO)) - Math.log(LOG_LO)) /
            (Math.log(LOG_HI) - Math.log(LOG_LO));
    return Math.max(0, Math.min(1, t)) * 100;
  }
  function worstIndex(a) {
    var k = 0;
    for (var i = 1; i < a.length; i++) if (a[i] > a[k]) k = i;
    return k;
  }
  function worstLayerName(a) { return LAYER_NAME[worstIndex(a)]; }

  function buildLayers() {
    var box = $('layerBars');
    var ctrl = ppmToPct(meta.thr_ctrl_ppm), stel = ppmToPct(meta.thr_stel_ppm),
        idlh = ppmToPct(meta.thr_idlh_ppm);
    var html = '<div class="lhead"><span>三层浓度（对数轴 0.05–30 ppm）</span>' +
      '<span>内控 ' + fmt(meta.thr_ctrl_ppm, 2) + ' · STEL ' + fmt(meta.thr_stel_ppm, 1) +
      ' · IDLH ' + fmt(meta.thr_idlh_ppm, 0) + '</span></div>';
    for (var i = 0; i < 3; i++) {
      html += '<div class="lrow" data-i="' + i + '">' +
        '<span class="lname">' + LAYER_NAME[i] + '</span>' +
        '<div class="ltrack">' +
        '<div class="lfill"></div>' +
        '<i class="lthr ctrl" style="left:' + ctrl + '%"></i>' +
        '<i class="lthr stel" style="left:' + stel + '%"></i>' +
        '<i class="lthr idlh" style="left:' + idlh + '%"></i>' +
        '</div>' +
        '<span class="lval">--</span>' +
        '</div>';
    }
    box.innerHTML = html;
    box.hidden = false;
  }

  function renderLayers(row) {
    if ($('layerBars').hidden) return;
    var rows = $('layerBars').querySelectorAll('.lrow');
    for (var i = 0; i < rows.length; i++) {
      var v = row.concPpm[i];
      var el = rows[i];
      el.querySelector('.lfill').style.width = ppmToPct(v) + '%';
      el.querySelector('.lval').textContent = fmt(v, 3) + ' ppm';
      el.classList.toggle('bad', v > meta.thr_idlh_ppm);
      el.classList.toggle('over', v > meta.thr_stel_ppm && v <= meta.thr_idlh_ppm);
      el.classList.toggle('warn', v > meta.thr_ctrl_ppm && v <= meta.thr_stel_ppm);
    }
  }

  // 场景 2 的三段判据条：每段一格，当前段高亮，过了打绿。
  function renderStages(row, isL2) {
    var box = $('stageStrip');
    if (!isL2 || !row.stages) { box.hidden = true; return; }
    box.hidden = false;
    var html = '';
    for (var i = 0; i < row.stages.length; i++) {
      var st = row.stages[i];
      var cls = st.ok ? 'stage ok' : (row.stage === i ? 'stage now' : 'stage');
      html += '<div class="' + cls + '">' +
        '<div class="si">第 ' + (i + 1) + ' 段</div>' +
        '<div class="sn">' + st.name + (st.ok ? ' ✓' : '') + '</div>' +
        '<div class="sh">保持 ' + fmt(st.holdS, 2) + ' / 2.00 s</div>' +
        '</div>';
    }
    if (box.innerHTML !== html) box.innerHTML = html;
  }

  // ---------- 场景 3：HUD / 三层浓度 / 步骤清单 / 出处 ----------
  var STEP_NAMES = ['换瓶', '检漏', '关阀', '撤离'];

  function ppm3ToPct(v) { return Math.max(0, Math.min(1, v / 10)) * 100; }

  function buildLayers3() {
    var box = $('layerBars3');
    var a1 = ppm3ToPct(meta.alarm1_ppm), a2 = ppm3ToPct(meta.alarm2_ppm),
        idl = ppm3ToPct(meta.thr_idlh_ppm);
    var html = '<div class="lhead"><span>三层浓度（线性轴 0–10 ppm）</span>' +
      '<span>一级 ' + fmt(meta.alarm1_ppm, 0) + ' · 二级 ' + fmt(meta.alarm2_ppm, 0) +
      ' · IDLH ' + fmt(meta.thr_idlh_ppm, 0) + '</span></div>';
    for (var i = 0; i < 3; i++) {
      html += '<div class="lrow" data-i="' + i + '">' +
        '<span class="lname">' + meta.layer_name[i] + '</span>' +
        '<div class="ltrack">' +
        '<div class="lfill"></div>' +
        '<i class="lthr a1" style="left:' + a1 + '%"></i>' +
        '<i class="lthr a2" style="left:' + a2 + '%"></i>' +
        '<i class="lthr idlh" style="left:' + idl + '%"></i>' +
        '</div>' +
        '<span class="lval">--</span>' +
        '</div>';
    }
    box.innerHTML = html;
  }

  function renderLayers3(row) {
    var cells = $('layerBars3').querySelectorAll('.lrow');
    for (var i = 0; i < cells.length; i++) {
      var v = row.conc_ppm[i];
      var el = cells[i];
      el.querySelector('.lfill').style.width = ppm3ToPct(v) + '%';
      el.querySelector('.lval').textContent = fmt(v, 2) + ' ppm';
      el.classList.toggle('bad', v > meta.thr_idlh_ppm);
      el.classList.toggle('over', v > meta.alarm2_ppm && v <= meta.thr_idlh_ppm);
      el.classList.toggle('warn', v > meta.alarm1_ppm && v <= meta.alarm2_ppm);
    }
  }

  function buildSteps3() {
    var box = $('stepStrip3');
    var html = '';
    for (var i = 0; i < 4; i++) {
      html += '<div class="step3" data-i="' + i + '">' +
        '<div class="si">第 ' + (i + 1) + ' 步</div>' +
        '<div class="sn">' + STEP_NAMES[i] + '</div>' +
        '</div>';
    }
    box.innerHTML = html;
  }

  function renderSteps3(row) {
    var cells = $('stepStrip3').querySelectorAll('.step3');
    for (var i = 0; i < cells.length; i++) {
      var el = cells[i];
      el.classList.toggle('ok', i < row.step);
      el.classList.toggle('now', i === row.step);
      el.querySelector('.sn').textContent =
        STEP_NAMES[i] + (i < row.step ? ' ✓' : '');
    }
  }

  function leakLabel(leak) {
    if (leak === 'gasket') return '垫漏';
    if (leak === 'blow') return '大喷';
    return '无';
  }

  function buildSources3() {
    var box = $('sourcesPanel');
    var det = document.createElement('details');
    det.className = 'src-details';
    var sum = document.createElement('summary');
    sum.textContent = '出处（' + meta.sources.length + ' 条 · 标准条款 / 报告原文）';
    det.appendChild(sum);
    var ul = document.createElement('ul');
    meta.sources.forEach(function (s) {
      var li = document.createElement('li');
      var k = document.createElement('span');
      k.className = 'src-k'; k.textContent = s.k;
      var v = document.createElement('span');
      v.className = 'src-v'; v.textContent = s.v;
      li.appendChild(k); li.appendChild(v); ul.appendChild(li);
    });
    det.appendChild(ul);
    box.appendChild(det);
  }

  function renderScene3(row) {
    // 探测器读数：超量程显示 >10
    $('hud3Det').textContent = row.det_over ? '>10' : fmt(row.det_ppm, 2);
    // 两级报警灯
    $('lampA1').classList.toggle('on', row.alarm >= 1);
    $('lampA2').classList.toggle('on', row.alarm >= 2);
    // 吸收装置运行状态
    $('hud3Abs').textContent = row.absorber ? '运行' : '停机';
    $('hud3Abs').classList.toggle('running', row.absorber);
    // 累计剂量 / 库外
    $('hud3Dose').textContent = fmt(row.dose, 1);
    $('hud3Out').textContent = '上限 ' + fmt(meta.dose_limit, 0) +
      ' ppm·s · 库外 ' + fmt(row.out_ppm, 2) + ' ppm';

    renderLayers3(row);
    renderSteps3(row);

    var vbox = $('verdictBox');
    vbox.classList.toggle('done', !!row.done);
    vbox.classList.toggle('fail', !row.done && row.outcome !== 'pending');
    $('phaseBadge').textContent = row.phase;
    $('reason').textContent = row.reason;

    // 四个状态片：库内/库外、轭钳、泄漏类型、吸收装置
    setChip('chipOpen', row.inside);
    $('chipOpen').lastChild.textContent = row.inside ? '库内' : '库外';
    setChip('chipFlow', row.yoke_on);
    $('chipFlow').lastChild.textContent = '轭钳 ' + (row.yoke_on ? '在位' : '拆下');
    setChip('chipConc', row.leak === 'none');
    $('chipConc').lastChild.textContent = '泄漏 ' + leakLabel(row.leak);
    setChip('chipSafe', row.absorber);
    $('chipSafe').lastChild.textContent = '吸收 ' + (row.absorber ? '运行' : '停机');

    $('timeline').value = idx;
    $('timeLabel').textContent = fmt(row.t, 2) + ' s';
    $('tickLabel').textContent = 'tick ' + row.tick;
  }

  function render() {
    if (!rows.length) return;
    var row = rows[idx];
    if (isS3) { renderScene3(row); draw(); return; }

    var isL2 = meta && meta.scene === 'leak2';
    $('hudOpen').textContent = fmt(isL2 ? row.openMax : row.open, 2);
    if (isL2) {
      $('hudOpenTip').textContent = '主 ' + fmt(row.open, 1) + '° · 支路 ' + fmt(row.openB, 1) + '°';
    }
    $('hudFlow').textContent = fmt(row.flow, 4);
    $('hudFlowRated').textContent = fmt(meta.q_rated, 4);
    var pct = meta.q_rated > 0 ? (row.flow / meta.q_rated) * 100 : 0;
    $('hudFlowPct').textContent = fmt(pct, 1) + '%';
    renderStages(row, isL2);

    if (isL2) {
      // 场景 2：主显示 ppm（氯气），mg/m³ 作副标；名字点明是哪一层
      var wi = row.worst;
      var ppm = row.worstPpm;
      var layer = wi == null ? worstLayerName(row.concPpm) : LAYER_NAME[wi];
      $('hudConcLabel').textContent = '房间浓度（最差层 · ' + layer + '）';
      $('hudConcUnit').textContent = 'ppm';
      $('hudConc').textContent = fmt(ppm, 3);
      var mg = row.conc[wi == null ? worstIndex(row.concPpm) : wi];
      $('hudConcPoint').textContent =
        fmt(mg, 2) + ' mg/m³ · 内控 ' + fmt(meta.thr_ctrl_ppm, 2) +
        ' / STEL ' + fmt(meta.thr_stel_ppm, 1) + ' / IDLH ' + fmt(meta.thr_idlh_ppm, 0) + ' ppm';
      renderLayers(row);
    } else {
      var mc = maxConc(row.conc);
      $('hudConc').textContent = fmt(mc.value, 3);
      $('hudConcPoint').textContent = '取最高：' + (mc.index + 1) + ' 号点';
    }

    // 保持窗按 2 位小数显示：判据是 2.0 s，1 位小数会把 1.98 s 抹成「2.0」，
    // 读起来像「已经保持满 2 s 却没过」。
    $('hudHold').textContent = fmt(row.holdS, 2);
    $('hudPhase').textContent = '阶段：' + row.phase;
    $('phaseBadge').textContent = row.phase;

    $('reason').textContent = row.reason;
    setChip('chipOpen', row.okOpen);
    setChip('chipFlow', row.okFlow);
    setChip('chipConc', row.okConc);
    setChip('chipSafe', row.okSafe);

    var box = $('verdictBox');
    box.classList.toggle('done', !!row.done);

    $('timeline').value = idx;
    $('timeLabel').textContent = fmt(row.t, 2) + ' s';
    $('tickLabel').textContent = 'tick ' + row.tick;

    draw();
  }

  // ---------- 回放控制 ----------
  function goTo(k) {
    idx = Math.max(0, Math.min(rows.length - 1, Math.round(k)));
    acc = 0;
    closeSummary(); // 拖动 / 跳转时收起结算遮罩，避免挡住回放
    render();
  }

  function pause() {
    playing = false;
    $('btnPlay').textContent = '▶ 播放';
    if (rafId) { cancelAnimationFrame(rafId); rafId = null; }
  }

  function play() {
    if (idx >= rows.length - 1) goTo(0);
    playing = true;
    $('btnPlay').textContent = '⏸ 暂停';
    lastTs = performance.now();
    rafId = requestAnimationFrame(loop);
  }

  function togglePlay() { playing ? pause() : play(); }

  function loop(ts) {
    if (!playing) return;
    var dt = Math.min(0.1, (ts - lastTs) / 1000);
    lastTs = ts;
    acc += dt * TPS * speed;
    var stepped = false;
    while (acc >= 1) {
      idx++;
      acc--;
      stepped = true;
      if (idx >= rows.length - 1) {
        idx = rows.length - 1;
        pause();
        var last = rows[idx];
        if (last.done || (isS3 && last.outcome !== 'pending')) openSummary();
        break;
      }
    }
    if (stepped) render();
    if (playing) rafId = requestAnimationFrame(loop);
  }

  function nearTick() {
    // 截断集没有判定完成时刻：直接落到最后一帧，展示「卡在哪一段」
    if (summary.done_tick == null) return rows.length - 1;
    // 场景 2 的判定发生在第三段保持结束时，前一刻就是 done_tick-1；
    // 场景 1 只有一个保持段，回到保持段的起点前一刻。
    if (meta && meta.scene === 'leak2') return summary.done_tick - 2;
    return summary.done_tick - meta.hold_ticks - 1;
  }

  function isDone() { return summary && summary.done_tick != null; }

  // ---------- 结算卡 ----------
  // 四种结局：颜色 + 一句话；correct_abort 文案必须原样出现「处置正确：已止损」。
  var OUTCOME3 = {
    sealed:          { cls: 'oc-sealed',    text: '处置完成：泄漏已断源' },
    correct_abort:   { cls: 'oc-abort',     text: '处置正确：已止损' },
    failed_exposure: { cls: 'oc-exposure',   text: '处置失败：逞强操作，吸入超限' },
    failed_timeout:  { cls: 'oc-timeout',   text: '处置失败：预算耗尽未止损' }
  };

  function openSummary3() {
    if (!summary) return;
    var card = $('summaryCard');
    Object.keys(OUTCOME3).forEach(function (k) { card.classList.remove(OUTCOME3[k].cls); });
    var om = OUTCOME3[summary.outcome] || { cls: '', text: summary.verdict };
    card.classList.add(om.cls);

    var dur = summary.ticks * meta.dt;
    $('sumTime').textContent = fmt(dur, 1);
    $('sumTimeUnit').style.display = '';
    $('sumTime').classList.remove('fallback');

    $('sumPeak').textContent = fmt(summary.worst_peak_ppm, 2);
    $('sumPeakUnit').textContent = 'ppm（最差层）';

    $('sumExposureLabel').textContent = '累计暴露';
    $('sumExposure').textContent = fmt(summary.dose, 1);
    $('sumExposureUnit').textContent = 'ppm·s';

    $('sumReboundLabel').textContent = '泄漏总量 / 库外';
    $('sumRebound').textContent = fmt(summary.leak_total_kg, 4) + ' kg · ' +
      fmt(summary.out_ppm, 2) + ' ppm';

    $('sumVerdict').textContent = om.text;
    var adv = $('sumAdvice');
    if (summary.advice) {
      adv.hidden = false;
      adv.textContent = '建议：' + summary.advice;
    } else {
      adv.hidden = true;
    }
    $('summaryOverlay').hidden = false;
  }

  function openSummary() {
    if (!summary) return;
    if (isS3) return openSummary3();
    if (isDone()) {
      $('sumTime').textContent = fmt(summary.done_s, 1);
      $('sumTimeUnit').style.display = '';
      $('sumTime').classList.remove('fallback');
    } else {
      // 截断集：预算秒数 = 实际 tick 数 × dt（未跑到判定完成）
      var budget = summary.ticks * meta.dt;
      $('sumTime').textContent = '未完成（预算 ' + fmt(budget, 1) + ' s）';
      $('sumTimeUnit').style.display = 'none';
      $('sumTime').classList.add('fallback');
    }
    $('sumPeak').textContent = fmt(summary.peak_conc_mg_m3, 2);
    $('sumExposure').textContent = fmt(summary.exposure_mg_s_m3, 1);
    if (meta.scene === 'leak2') {
      $('sumReboundLabel').textContent = '风机';
      $('sumExposureLabel').textContent = '累计暴露（三层之和）';
      $('sumRebound').textContent = summary.fan_on ? '已启动' : '未启动';
      $('sumPeakUnit').textContent = 'ppm（最差层）';
      $('sumPeak').textContent = fmt(summary.worst_peak_ppm, 2);
      if (summary.outcome === 'failed') {
        // 终局失败：不显示「预算没用完」，只显示结论与建议
        $('sumTime').textContent = '未完成（终局失败）';
        $('sumTimeUnit').style.display = 'none';
        $('sumTime').classList.add('fallback');
      }
    } else {
      $('sumRebound').textContent = summary.rebound ? '有' : '无';
    }
    $('sumVerdict').textContent = summary.verdict;
    var adv = $('sumAdvice');
    if (summary.advice) {
      adv.hidden = false;
      adv.textContent = '建议：' + summary.advice;
    } else {
      adv.hidden = true;
    }
    $('summaryOverlay').hidden = false;
  }

  function closeSummary() {
    $('summaryOverlay').hidden = true;
  }

  // ---------- 事件 ----------
  function bindEvents() {
    $('btnPlay').addEventListener('click', togglePlay);
    $('btnStart').addEventListener('click', function () { pause(); goTo(0); });
    $('btnNear').addEventListener('click', function () {
      var n = nearTick();
      if (n < 0) return;
      pause();
      goTo(n);
    });
    $('btnSummary').addEventListener('click', openSummary);
    $('btnCloseSummary').addEventListener('click', closeSummary);

    $('speedGroup').addEventListener('click', function (e) {
      var btn = e.target.closest('.speed-btn');
      if (!btn) return;
      speed = parseFloat(btn.dataset.speed);
      var btns = document.querySelectorAll('.speed-btn');
      btns.forEach(function (b) { b.classList.toggle('active', b === btn); });
    });

    $('timeline').addEventListener('input', function () {
      pause();
      goTo(parseInt(this.value, 10));
    });

    document.addEventListener('keydown', function (e) {
      if (e.target && (e.target.tagName === 'INPUT' && e.target.type === 'range')) {
        // 时间轴自身也支持方向键
      }
      switch (e.code) {
        case 'Space':
          e.preventDefault();
          togglePlay();
          break;
        case 'ArrowRight':
          e.preventDefault();
          pause();
          goTo(idx + (e.shiftKey ? TPS : 1));
          break;
        case 'ArrowLeft':
          e.preventDefault();
          pause();
          goTo(idx - (e.shiftKey ? TPS : 1));
          break;
        case 'Home':
          e.preventDefault();
          pause();
          goTo(0);
          break;
        case 'End':
          e.preventDefault();
          pause();
          goTo(rows.length - 1);
          break;
      }
    });

    window.addEventListener('resize', render);
  }

  // ---------- 启动 ----------
  function init() {
    bindEvents();
    // 场景 1/2/3 × 脚本/残差：页面只换记录文件，不算模型、不算判据。
    var q = new URLSearchParams(location.search);
    var sceneNo = q.get('scene') === '3' ? 3 : (q.get('scene') === '2' ? 2 : 1);
    var preset2 = q.get('preset') || 'normal';
    var PRESETS3 = ['sealed', 'abort', 'proceed', 'timeout'];
    var preset3 = q.get('preset') || 'sealed';
    if (PRESETS3.indexOf(preset3) < 0) preset3 = 'sealed';
    var pol = q.get('policy') === 'trained' ? 'trained' : 'script';
    var traceUrl = q.get('trace') || (sceneNo === 3
      ? 'data/scene3/trace-' + preset3 + '.json'
      : sceneNo === 2
        ? 'data/scene2/trace-' + preset2 + '.json'
        : (pol === 'trained' ? 'data/trace-trained.json' : 'data/trace.json'));
    var sw = document.querySelectorAll('#policySwitch .ps');
    for (var i = 0; i < sw.length; i++) {
      if (sw[i].getAttribute('data-p') === pol) sw[i].classList.add('on');
      if (sceneNo === 2 && sw[i].getAttribute('data-p') === 'trained') {
        sw[i].classList.add('disabled');
        sw[i].title = '场景 2 还没有训练权重（训练这条线按计划先停）';
      }
    }
    if (sceneNo === 3) $('policySwitch').hidden = true;
    var ss = document.querySelectorAll('#sceneSwitch .ps');
    for (var j = 0; j < ss.length; j++) {
      if (ss[j].getAttribute('data-s') === String(sceneNo)) ss[j].classList.add('on');
    }
    fetch(traceUrl)
      .then(function (res) {
        if (!res.ok) throw new Error('HTTP ' + res.status);
        return res.json();
      })
      .then(function (json) {
        data = json; meta = json.meta; summary = json.summary; rows = json.rows;
        isS3 = meta.scene === 'chlorine-room';
        if (meta.scene === 'leak2') {
          document.body.classList.add('scene2');
          $('timeNote').hidden = false;
          $('timeNote').textContent =
            '时间压缩 ×' + fmt(meta.time_scale, 0) + ' · 画面 ' +
            fmt(rows.length / 60, 0) + ' s ≈ 现实 ' + fmt(rows.length / 6, 0) + ' s';
          $('cfdNote').textContent =
            '三层分区模型（低 0–0.8 m / 中 0.8–1.8 m / 高 1.8 m 以上），非 CFD，层间交换系数为标定占位';
          $('cfdNote').title = meta.model_note;
          buildLayers();
        }
        if (isS3) {
          document.body.classList.add('scene3');
          $('hud').hidden = true;
          $('layerBars').hidden = true;
          $('stageStrip').hidden = true;
          $('legend12').hidden = true;
          $('legend3').hidden = false;
          $('hud3').hidden = false;
          $('layerBars3').hidden = false;
          $('stepStrip3').hidden = false;
          $('sourcesPanel').hidden = false;
          $('timeNote').hidden = false;
          $('timeNote').textContent =
            '时间压缩 ×' + fmt(meta.time_scale, 0) + ' · 回放采样 6 Hz';
          $('cfdNote').textContent =
            '三层分区集中参数模型（低 0–1.0 m / 中 1.0–2.0 m / 高 2.0 m 以上），非 CFD';
          $('cfdNote').title = meta.model_note;
          buildLayers3();
          buildSteps3();
          buildSources3();
        }
        var durS = summary.duration_s != null ? summary.duration_s : summary.ticks * meta.dt;
        $('metaChips').innerHTML =
          '<span>seed ' + meta.seed + '</span>' +
          '<span>' + rows.length + ' ticks</span>' +
          '<span>' + fmt(durS, 2) + ' s</span>' +
          '<span>' + summary.verdict + '</span>';
        var tl = $('timeline');
        tl.max = rows.length - 1;
        // 场景 2/3 的截断集与终局失败集保留该按钮：跳到最后一帧，看它卡在哪一步
        if (!isDone() && meta.scene !== 'leak2' && !isS3) {
          var nearBtn = $('btnNear');
          nearBtn.disabled = true;
          nearBtn.classList.add('disabled');
        }
        goTo(0);
      })
      .catch(function (err) {
        $('reason').textContent = '记录加载失败：' + err.message;
      });
  }

  // 自检钩子（CDP 调用）
  window.__replay = {
    goTo: goTo,
    rows: function () { return rows; },
    play: play,
    pause: pause,
    openSummary: openSummary,
    closeSummary: closeSummary,
    nearTick: nearTick,
    meta: function () { return meta; },
    summary: function () { return summary; },
    isScene3: function () { return isS3; },
    state: function () {
      if (!rows.length) return null;
      var r = rows[idx];
      return {
        idx: idx, tick: r.tick, t: r.t, phase: r.phase, reason: r.reason,
        open: r.open, flow: r.flow, conc: r.conc, holdS: r.holdS,
        ok: [r.okOpen, r.okFlow, r.okConc, r.okSafe], done: r.done
      };
    },
    state3: function () {
      if (!rows.length) return null;
      var r = rows[idx];
      return {
        idx: idx, tick: r.tick, t: r.t, phase: r.phase, step: r.step,
        arm: r.arm, inside: r.inside, main_deg: r.main_deg, yoke_on: r.yoke_on,
        leak: r.leak, q_mg_s: r.q_mg_s, conc_ppm: r.conc_ppm,
        det_ppm: r.det_ppm, det_over: r.det_over, alarm: r.alarm,
        absorber: r.absorber, dose: r.dose, out_ppm: r.out_ppm,
        outcome: r.outcome, done: r.done, reason: r.reason
      };
    }
  };

  init();
})();
