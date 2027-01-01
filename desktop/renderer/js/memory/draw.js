// Puts points and lines on a canvas: with WebGL2, or, where there is none,
// with the plain canvas. Both take the same numbers, already in pixels.
//   points: x, y, radius, r, g, b, a, hollow   (POINT numbers each)
//   lines:  x, y, r, g, b, a, along            (LINE numbers for each end; `along` < 0: not dashed)
// Links by the thousand stay on the card, which finds their ends and bends by
// itself (`web`, WebGL2 only): a picture tells it where the nodes are, no more.
//   web.links: from, to, r, g, b, a, by way of the core, dashed   (LINK numbers each)
//   web.nodes: x, y, z, how much of it is to be seen
export const POINT = 8;
export const LINE = 7;
export const LINK = 8;
/** How strongly what is near looks larger. */
export const FOCAL = 900;

const POINTS_V = `#version 300 es
in vec2 at; in float radius; in vec4 color; in float hollow;
uniform vec2 size; out vec4 c; out float r; out float h;
void main() {
  gl_Position = vec4(at.x / size.x * 2.0 - 1.0, 1.0 - at.y / size.y * 2.0, 0.0, 1.0);
  gl_PointSize = radius * 2.0 + 3.0; c = color; r = radius; h = hollow;
}`;
// A cut stone: six edges, six facets that take the light differently, and a
// flat table in the middle. Small ones are simply dots.
const POINTS_F = `#version 300 es
precision highp float;
in vec4 c; in float r; in float h; out vec4 o;
const float light[6] = float[6](1.20, 1.07, 0.90, 0.78, 0.86, 1.05);
void main() {
  vec2 p = (gl_PointCoord - 0.5) * (r * 2.0 + 3.0);
  vec2 q = abs(p);
  float hex = max(q.x * 0.8660254 + q.y * 0.5, q.y) / 0.94;
  float cut = smoothstep(4.0, 7.0, r);
  float d = mix(length(p), hex, cut);
  float edge = 1.0 - smoothstep(r - 0.7, r + 0.7, d);
  if (h > 0.5) edge *= smoothstep(r - 2.4, r - 1.2, d);
  float a = atan(p.y, p.x) / 6.2831853 + 0.5;
  float side = light[int(floor(a * 6.0 + 0.0001)) % 6];
  float table = 1.0 - smoothstep(r * 0.5 - 0.6, r * 0.5 + 0.6, hex);
  float shade = mix(1.0, mix(side, 1.12, table * 0.75), cut);
  o = vec4(min(c.rgb * shade, 1.0), 1.0) * c.a * edge;
}`;
const LINES_V = `#version 300 es
in vec2 at; in vec4 color; in float along; uniform vec2 size; out vec4 c; out float d;
void main() { gl_Position = vec4(at.x / size.x * 2.0 - 1.0, 1.0 - at.y / size.y * 2.0, 0.0, 1.0); c = color; d = along; }`;
const LINES_F = `#version 300 es
precision highp float;
in vec4 c; in float d; out vec4 o;
void main() { if (d >= 0.0 && mod(d, 7.0) > 3.0) discard; o = vec4(c.rgb, 1.0) * c.a; }`;

// The skin of the brain: facets that take a little light, brighter towards
// the rim, and the lines of its folds. Behind everything else.
const HULL_V = `#version 300 es
in vec3 at; in vec3 nor; uniform vec4 turn; uniform vec3 mid; uniform vec4 lens; uniform vec4 frame; uniform float lift;
out vec3 v; out vec3 n; out vec3 own;
vec3 turned(vec3 p) { float x = p.x * turn.x + p.z * turn.y; float z = p.z * turn.x - p.x * turn.y; return vec3(x, p.y * turn.z - z * turn.w, z * turn.z + p.y * turn.w); }
void main() {
  own = at; v = turned(at * lens.x - mid); n = turned(nor);
  float s = lens.y * ${FOCAL}.0 / max(200.0, ${FOCAL}.0 + v.z * lens.z);
  vec2 px = frame.zw + v.xy * s;
  gl_Position = vec4(px.x / frame.x * 2.0 - 1.0, 1.0 - px.y / frame.y * 2.0, v.z / (lens.x * 3.0) - lift, 1.0);
}`;
const HULL_F = `#version 300 es
precision highp float;
in vec3 v; in vec3 n; in vec3 own; uniform vec4 color; uniform vec4 spark[6]; uniform vec3 fire; uniform float kind; out vec4 o;
void main() {
  float facing = -normalize(n).z;
  float rim = pow(1.0 - clamp(abs(facing), 0.0, 1.0), 3.0);
  float a;
  if (kind < 0.5) {
    vec3 f = normalize(cross(dFdx(v), dFdy(v)));
    if (f.z > 0.0) f = -f;
    a = 0.035 + 0.075 * max(0.0, dot(f, normalize(vec3(-0.45, -0.75, -0.5)))) + 0.30 * rim;
  } else if (kind < 1.5) a = 0.05 + 0.05 * rim;
  else a = 0.34 * smoothstep(-0.05, 0.35, facing) + 0.12;
  float hot = 0.0;
  for (int i = 0; i < 6; i++) { vec3 d = own - spark[i].xyz; hot += spark[i].w * exp(-dot(d, d) * 26.0); }
  hot = min(hot, 1.0);
  a = (a * (1.0 + hot * 1.6) + (kind < 0.5 ? hot * 0.10 : 0.0)) * color.a;
  o = vec4(mix(color.rgb, fire, hot * 0.7), 1.0) * min(a, 1.0);
}`;

const WEB_V = `#version 300 es
precision highp float; precision highp sampler2D;
in vec2 ends; in vec4 tint; in vec2 way;
uniform sampler2D nodes; uniform vec4 turn; uniform vec3 mid; uniform vec4 lens; uniform vec4 frame; uniform vec4 more; uniform float low;
out vec4 c; out float d;
vec4 node(float i) { int k = int(i); return texelFetch(nodes, ivec2(k & 1023, k >> 10), 0); }
vec3 seen(vec3 p) {
  p -= mid;
  if (lens.w > 0.5) return vec3(frame.zw + p.xy * lens.y, 0.0);
  float x = p.x * turn.x + p.z * turn.y; float z = p.z * turn.x - p.x * turn.y;
  p = vec3(x, p.y * turn.z - z * turn.w, z * turn.z + p.y * turn.w);
  return vec3(frame.zw + p.xy * lens.y * ${FOCAL}.0 / max(200.0, ${FOCAL}.0 + p.z * lens.z), p.z);
}
void main() {
  vec4 a = node(ends.x), b = node(ends.y);
  vec3 pa = seen(a.xyz), pb = seen(b.xyz);
  float t = float((gl_VertexID + 1) / 2) / more.x;
  vec2 p = mix(pa.xy, pb.xy, t);
  if (way.x > 0.5) {
    vec2 m = seen((a.xyz + b.xyz) * 0.21 + vec3(0.0, low, 0.0)).xy;
    p = mix(mix(pa.xy, m, t), mix(m, pb.xy, t), t);
  }
  float deep = lens.w > 0.5 ? 1.0 : 0.74 - 0.13 * (pa.z + pb.z) / more.y;
  float s = min(a.w, b.w);
  c = vec4(tint.rgb, tint.a * s * s * deep);
  if (ends.x == more.z || ends.y == more.z || c.a < 0.008) { gl_Position = vec4(2.0, 2.0, 2.0, 1.0); c.a = 0.0; }
  else gl_Position = vec4(p.x / frame.x * 2.0 - 1.0, 1.0 - p.y / frame.y * 2.0, 0.0, 1.0);
  d = way.y > 0.5 ? t * distance(pa.xy, pb.xy) / more.w : -1.0;
}`;

/** The card begins with it; whether it went well is asked in `check`, since asking waits for it. */
function program(gl, vertex, fragment) {
  const p = gl.createProgram();
  for (const [type, text] of [[gl.VERTEX_SHADER, vertex], [gl.FRAGMENT_SHADER, fragment]]) {
    const s = gl.createShader(type);
    gl.shaderSource(s, text);
    gl.compileShader(s);
    gl.attachShader(p, s);
  }
  gl.linkProgram(p);
  return p;
}

const programs = (gl) => ({
  points: program(gl, POINTS_V, POINTS_F),
  lines: program(gl, LINES_V, LINES_F),
  skin: program(gl, HULL_V, HULL_F),
  net: program(gl, WEB_V, LINES_F),
});

function check(gl, p) {
  if (gl.getProgramParameter(p, gl.LINK_STATUS)) return;
  const said = gl.getAttachedShaders(p).map((s) => gl.getShaderInfoLog(s)).filter(Boolean);
  throw new Error([gl.getProgramInfoLog(p), ...said].filter(Boolean).join('\n'));
}

function withGl(gl, made) {
  for (const p of Object.values(made)) check(gl, p);
  const make = (p, stride, fields) => {
    const vao = gl.createVertexArray();
    const buffer = gl.createBuffer();
    gl.bindVertexArray(vao);
    gl.bindBuffer(gl.ARRAY_BUFFER, buffer);
    let offset = 0;
    for (const [name, n] of fields) {
      const at = gl.getAttribLocation(p, name);
      gl.enableVertexAttribArray(at);
      gl.vertexAttribPointer(at, n, gl.FLOAT, false, stride * 4, offset * 4);
      offset += n;
    }
    const size = gl.getUniformLocation(p, 'size');
    return (mode, data, count, width, height) => {
      if (!count) return;
      gl.useProgram(p);
      gl.bindVertexArray(vao);
      gl.bindBuffer(gl.ARRAY_BUFFER, buffer);
      gl.bufferData(gl.ARRAY_BUFFER, data.subarray(0, count * stride), gl.STREAM_DRAW);
      gl.uniform2f(size, width, height);
      gl.drawArrays(mode, 0, count);
    };
  };
  const points = make(made.points, POINT, [['at', 2], ['radius', 1], ['color', 4], ['hollow', 1]]);
  const lines = make(made.lines, LINE, [['at', 2], ['color', 4], ['along', 1]]);
  // The skin stays on the card; for a picture only the camera is told.
  const { skin, net } = made;
  const at = Object.fromEntries(['turn', 'mid', 'lens', 'frame', 'lift', 'color', 'spark', 'fire', 'kind'].map((name) => [name, gl.getUniformLocation(skin, name)]));
  let shapes = null;
  const keep = (data) => {
    const vao = gl.createVertexArray();
    gl.bindVertexArray(vao);
    gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
    gl.bufferData(gl.ARRAY_BUFFER, data, gl.STATIC_DRAW);
    for (const [name, offset] of [['at', 0], ['nor', 12]]) {
      const place = gl.getAttribLocation(skin, name);
      gl.enableVertexAttribArray(place);
      gl.vertexAttribPointer(place, 3, gl.FLOAT, false, 24, offset);
    }
    return { vao, count: data.length / 6 };
  };
  const drawSkin = ({ skin: { shape, color, fire, sparks, turn, mid, lens, centre }, width, height }) => {
    shapes = shapes || { faces: keep(shape.faces), edges: keep(shape.edges), folds: keep(shape.folds) };
    gl.useProgram(skin);
    gl.uniform4f(at.turn, ...turn);
    gl.uniform3f(at.mid, ...mid);
    gl.uniform4f(at.lens, ...lens, 0);
    gl.uniform4f(at.frame, width, height, ...centre);
    gl.uniform4fv(at.spark, sparks);
    gl.uniform3f(at.fire, fire[0], fire[1], fire[2]);
    const pass = (part, mode, kind, alpha, lift) => {
      gl.uniform1f(at.kind, kind);
      gl.uniform1f(at.lift, lift);
      gl.uniform4f(at.color, color[0], color[1], color[2], color[3] * alpha);
      gl.bindVertexArray(part.vao);
      gl.drawArrays(mode, 0, part.count);
    };
    // The far side, through the near one, very faint.
    pass(shapes.folds, gl.LINES, 2, 0.16, 0);
    // Then what is in front only: first how far away it is, then its light.
    gl.enable(gl.DEPTH_TEST);
    gl.depthFunc(gl.LEQUAL);
    gl.colorMask(false, false, false, false);
    pass(shapes.faces, gl.TRIANGLES, 0, 1, 0);
    gl.colorMask(true, true, true, true);
    gl.depthMask(false);
    pass(shapes.faces, gl.TRIANGLES, 0, 1, 0);
    pass(shapes.edges, gl.LINES, 1, 1, 0.002);
    pass(shapes.folds, gl.LINES, 2, 1, 0.006);
    gl.depthMask(true);
    gl.disable(gl.DEPTH_TEST);
  };
  const its = Object.fromEntries(['turn', 'mid', 'lens', 'frame', 'more', 'low', 'nodes'].map((name) => [name, gl.getUniformLocation(net, name)]));
  const [netArray, netBuffer, netPlaces] = [gl.createVertexArray(), gl.createBuffer(), gl.createTexture()];
  gl.bindVertexArray(netArray);
  gl.bindBuffer(gl.ARRAY_BUFFER, netBuffer);
  for (const [name, n, offset] of [['ends', 2, 0], ['tint', 4, 2], ['way', 2, 6]]) {
    const place = gl.getAttribLocation(net, name);
    gl.enableVertexAttribArray(place);
    gl.vertexAttribPointer(place, n, gl.FLOAT, false, LINK * 4, offset * 4);
    gl.vertexAttribDivisor(place, 1);
  }
  gl.bindTexture(gl.TEXTURE_2D, netPlaces);
  for (const [what, value] of [[gl.TEXTURE_MIN_FILTER, gl.NEAREST], [gl.TEXTURE_MAG_FILTER, gl.NEAREST], [gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE], [gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE]]) gl.texParameteri(gl.TEXTURE_2D, what, value);
  let held = null; // the links that are on the card
  let rows = 0;
  const drawWeb = ({ web, width, height }) => {
    if (!web.links.length) return;
    gl.useProgram(net);
    gl.bindVertexArray(netArray);
    if (held !== web.links) {
      gl.bindBuffer(gl.ARRAY_BUFFER, netBuffer);
      gl.bufferData(gl.ARRAY_BUFFER, web.links, gl.STATIC_DRAW);
      held = web.links;
    }
    const high = web.nodes.length / 4096;
    if (rows !== high) gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA32F, 1024, high, 0, gl.RGBA, gl.FLOAT, web.nodes);
    else gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, 1024, high, gl.RGBA, gl.FLOAT, web.nodes);
    rows = high;
    gl.uniform1i(its.nodes, 0);
    gl.uniform4f(its.turn, ...web.turn);
    gl.uniform3f(its.mid, ...web.mid);
    gl.uniform4f(its.lens, ...web.lens, web.level ? 1 : 0);
    gl.uniform4f(its.frame, width, height, ...web.centre);
    gl.uniform4f(its.more, web.bends, web.reach, web.skip, web.dpr);
    gl.uniform1f(its.low, web.low);
    gl.drawArraysInstanced(gl.LINES, 0, web.bends * 2, web.links.length / LINK);
  };
  gl.enable(gl.BLEND);
  gl.blendFunc(gl.ONE, gl.ONE_MINUS_SRC_ALPHA);
  return (frame) => {
    const { width, height, points: p, pointCount, lines: l, lineCount } = frame;
    gl.viewport(0, 0, width, height);
    gl.clearColor(0, 0, 0, 0);
    gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT);
    if (frame.skin) drawSkin(frame);
    if (frame.web) drawWeb(frame);
    lines(gl.LINES, l, lineCount * 2, width, height);
    points(gl.POINTS, p, pointCount, width, height);
  };
}

const css = (d, i, a = d[i + 3]) => `rgba(${Math.round(d[i] * 255)},${Math.round(d[i + 1] * 255)},${Math.round(d[i + 2] * 255)},${a.toFixed(2)})`;

function withPlain(ctx) {
  /** Only the folds that look at us, in one stroke. */
  const drawSkin = ({ shape, color, turn: [cy, sy, cp, sp], mid, lens: [size, zoom, near], centre }) => {
    const f = shape.folds;
    const path = new Path2D();
    const put = (i, how) => {
      const x = f[i] * size - mid[0], y = f[i + 1] * size - mid[1], z = f[i + 2] * size - mid[2];
      const rz = z * cy - x * sy;
      const s = (zoom * FOCAL) / Math.max(200, FOCAL + (rz * cp + y * sp) * near);
      path[how](centre[0] + (x * cy + z * sy) * s, centre[1] + (y * cp - rz * sp) * s);
    };
    for (let i = 0; i < f.length; i += 12) {
      if ((f[i + 5] * cy - f[i + 3] * sy) * cp + f[i + 4] * sp > -0.1) continue;
      put(i, 'moveTo');
      put(i + 6, 'lineTo');
    }
    ctx.setLineDash([]);
    ctx.strokeStyle = css([color[0], color[1], color[2], color[3] * 0.4], 0);
    ctx.stroke(path);
  };
  return (frame) => {
    const { width, height, points: p, pointCount, lines: l, lineCount } = frame;
    ctx.clearRect(0, 0, width, height);
    if (frame.skin) drawSkin(frame.skin);
    // Lines of one colour in one stroke.
    const strokes = new Map();
    for (let i = 0; i < lineCount; i += 1) {
      const k = i * 2 * LINE;
      if (l[k + 5] < 0.012) continue;
      const key = `${css(l, k + 2)}|${l[k + 6] < 0 ? '' : 'dash'}`;
      if (!strokes.has(key)) strokes.set(key, new Path2D());
      const path = strokes.get(key);
      path.moveTo(l[k], l[k + 1]);
      path.lineTo(l[k + LINE], l[k + LINE + 1]);
    }
    for (const [key, path] of strokes) {
      const [color, dash] = key.split('|');
      ctx.strokeStyle = color;
      ctx.setLineDash(dash ? [3, 4] : []);
      ctx.stroke(path);
    }
    ctx.setLineDash([]);
    for (let i = 0; i < pointCount; i += 1) {
      const k = i * POINT;
      const r = p[k + 2];
      ctx.beginPath();
      if (r < 5) ctx.arc(p[k], p[k + 1], r, 0, Math.PI * 2);
      else for (let s = 0; s < 6; s += 1) ctx.lineTo(p[k] + Math.cos((s * Math.PI) / 3) * r * 1.08, p[k + 1] + Math.sin((s * Math.PI) / 3) * r * 1.08);
      ctx.closePath();
      if (p[k + 7] > 0.5) {
        ctx.strokeStyle = css(p, k + 3);
        ctx.stroke();
        continue;
      }
      ctx.fillStyle = css(p, k + 3);
      ctx.fill();
      if (r < 5) continue;
      ctx.fillStyle = `rgba(255,255,255,${(0.16 * p[k + 6]).toFixed(2)})`;
      ctx.beginPath();
      for (let s = 0; s < 6; s += 1) ctx.lineTo(p[k] + Math.cos((s * Math.PI) / 3) * r * 0.55, p[k + 1] + Math.sin((s * Math.PI) / 3) * r * 0.55);
      ctx.fill();
    }
  };
}

/**
 * → { kind: 'webgl' | 'canvas', paint(frame), canvas, end() }. The card gets
 * ready beside the window: until then nothing is painted, and `ready` is
 * called when something can be. A lost WebGL context calls `lost`.
 */
export function painter(make, { lost, ready }) {
  const plain = (canvas) => ({ kind: 'canvas', paint: withPlain(canvas.getContext('2d')), canvas, end: () => {} });
  const without = (err) => console.info('The memory is drawn without WebGL', err);
  const canvas = make();
  try {
    const gl = canvas.getContext('webgl2', { alpha: true, antialias: true, premultipliedAlpha: true, powerPreference: 'low-power' });
    if (gl) {
      const beside = gl.getExtension('KHR_parallel_shader_compile');
      const made = programs(gl);
      let over = false;
      const pen = { kind: 'webgl', paint() {}, canvas, end() { over = true; gl.getExtension('WEBGL_lose_context')?.loseContext(); } };
      const look = () => {
        if (over || gl.isContextLost()) return;
        if (beside && Object.values(made).some((p) => !gl.getProgramParameter(p, beside.COMPLETION_STATUS_KHR))) {
          setTimeout(look, 8);
          return;
        }
        try {
          pen.paint = withGl(gl, made);
        } catch (err) {
          without(err);
          over = true;
          const { width, height } = canvas;
          Object.assign(pen, plain(Object.assign(make(), { width, height })));
          canvas.replaceWith(pen.canvas);
        }
        ready();
      };
      canvas.addEventListener('webglcontextlost', (ev) => { ev.preventDefault(); if (!over) lost(); });
      setTimeout(look);
      return pen;
    }
  } catch (err) {
    without(err);
  }
  return plain(make());
}
