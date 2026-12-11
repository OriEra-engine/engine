/* OriEra 18-hazard-valve · 纯回放器（所有判定数字来自 rows，页面不重算） */
(function () {
  'use strict';

  // ---------- 状态 ----------
  var data = null, meta = null, summary = null, rows = [];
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
    var tol = meta.conc_tol;
    for (var i = 0; i < SAMPLE_POS.length; i++) {
      var pos = SAMPLE_POS[i];
      var c = row.conc[i];
      var s = toScreen(pos[0], pos[1], size);
      var over = c > tol;
      var base = over ? '229,83,75' : '63,185,111';
      var halo = 14 + Math.min(c, 14) * 3.2;
      var grad = ctx.createRadialGradient(s[0], s[1], 2, s[0], s[1], halo);
      grad.addColorStop(0, 'rgba(' + base + ',0.55)');
      grad.addColorStop(1, 'rgba(' + base + ',0)');
      ctx.fillStyle = grad;
      ctx.beginPath(); ctx.arc(s[0], s[1], halo, 0, Math.PI * 2); ctx.fill();
      ctx.fillStyle = 'rgb(' + base + ')';
      ctx.beginPath(); ctx.arc(s[0], s[1], 5, 0, Math.PI * 2); ctx.fill();
      ctx.fillStyle = '#d8e0e8';
      ctx.font = '11px ui-monospace, Menlo, monospace';
      ctx.fillText((i + 1) + '号 ' + fmt(c, 3), s[0] + 10, s[1] + 4);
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

  function draw() {
    if (!rows.length) return;
    var row = rows[idx];
    var size = canvasSize();
    drawGrid(size);
    drawSafeZone(size);
    drawSamples(row, size);
    drawValve(row, size);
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

  function render() {
    if (!rows.length) return;
    var row = rows[idx];

    $('hudOpen').textContent = fmt(row.open, 2);
    $('hudFlow').textContent = fmt(row.flow, 4);
    $('hudFlowRated').textContent = fmt(meta.q_rated, 4);
    var pct = meta.q_rated > 0 ? (row.flow / meta.q_rated) * 100 : 0;
    $('hudFlowPct').textContent = fmt(pct, 1) + '%';

    var mc = maxConc(row.conc);
    $('hudConc').textContent = fmt(mc.value, 3);
    $('hudConcPoint').textContent = '取最高：' + (mc.index + 1) + ' 号点';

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
        if (rows[idx].done) openSummary();
        break;
      }
    }
    if (stepped) render();
    if (playing) rafId = requestAnimationFrame(loop);
  }

  function nearTick() {
    if (summary.done_tick == null) return -1;
    return summary.done_tick - meta.hold_ticks - 1;
  }

  function isDone() { return summary && summary.done_tick != null; }

  // ---------- 结算卡 ----------
  function openSummary() {
    if (!summary) return;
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
    $('sumRebound').textContent = summary.rebound ? '有' : '无';
    $('sumVerdict').textContent = summary.verdict;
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
    // 同一 seed 的两份记录：脚本（零残留）与训练出来的残差策略。
    var q = new URLSearchParams(location.search);
    var pol = q.get('policy') === 'trained' ? 'trained' : 'script';
    var traceUrl = q.get('trace') ||
      (pol === 'trained' ? 'data/trace-trained.json' : 'data/trace.json');
    var sw = document.querySelectorAll('#policySwitch .ps');
    for (var i = 0; i < sw.length; i++) {
      if (sw[i].getAttribute('data-p') === pol) sw[i].classList.add('on');
    }
    fetch(traceUrl)
      .then(function (res) {
        if (!res.ok) throw new Error('HTTP ' + res.status);
        return res.json();
      })
      .then(function (json) {
        data = json; meta = json.meta; summary = json.summary; rows = json.rows;
        $('metaChips').innerHTML =
          '<span>seed ' + meta.seed + '</span>' +
          '<span>' + rows.length + ' ticks</span>' +
          '<span>' + fmt(summary.duration_s, 2) + ' s</span>' +
          '<span>' + summary.verdict + '</span>';
        var tl = $('timeline');
        tl.max = rows.length - 1;
        if (!isDone()) {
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
    play: play,
    pause: pause,
    openSummary: openSummary,
    closeSummary: closeSummary,
    nearTick: nearTick,
    state: function () {
      if (!rows.length) return null;
      var r = rows[idx];
      return {
        idx: idx, tick: r.tick, t: r.t, phase: r.phase, reason: r.reason,
        open: r.open, flow: r.flow, conc: r.conc, holdS: r.holdS,
        ok: [r.okOpen, r.okFlow, r.okConc, r.okSafe], done: r.done
      };
    }
  };

  init();
})();
