// Puts points and lines on a canvas: with WebGL2, or, where there is none,
// with the plain canvas. Both take the same numbers, already in pixels.
//   points: x, y, radius, r, g, b, a, hollow   (POINT numbers each)
//   lines:  x, y, r, g, b, a, along            (LINE numbers for each end; `along` < 0: not dashed)
export const POINT = 8;
export const LINE = 7;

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

function program(gl, vertex, fragment) {
  const p = gl.createProgram();
  for (const [type, text] of [[gl.VERTEX_SHADER, vertex], [gl.FRAGMENT_SHADER, fragment]]) {
    const s = gl.createShader(type);
    gl.shaderSource(s, text);
    gl.compileShader(s);
    if (!gl.getShaderParameter(s, gl.COMPILE_STATUS)) throw new Error(gl.getShaderInfoLog(s));
    gl.attachShader(p, s);
  }
  gl.linkProgram(p);
  if (!gl.getProgramParameter(p, gl.LINK_STATUS)) throw new Error(gl.getProgramInfoLog(p));
  return p;
}

function withGl(gl) {
  const make = (vertex, fragment, stride, fields) => {
    const p = program(gl, vertex, fragment);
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
  const points = make(POINTS_V, POINTS_F, POINT, [['at', 2], ['radius', 1], ['color', 4], ['hollow', 1]]);
  const lines = make(LINES_V, LINES_F, LINE, [['at', 2], ['color', 4], ['along', 1]]);
  gl.enable(gl.BLEND);
  gl.blendFunc(gl.ONE, gl.ONE_MINUS_SRC_ALPHA);
  return ({ width, height, points: p, pointCount, lines: l, lineCount }) => {
    gl.viewport(0, 0, width, height);
    gl.clearColor(0, 0, 0, 0);
    gl.clear(gl.COLOR_BUFFER_BIT);
    lines(gl.LINES, l, lineCount * 2, width, height);
    points(gl.POINTS, p, pointCount, width, height);
  };
}

const css = (d, i, a = d[i + 3]) => `rgba(${Math.round(d[i] * 255)},${Math.round(d[i + 1] * 255)},${Math.round(d[i + 2] * 255)},${a.toFixed(2)})`;

function withPlain(ctx) {
  return ({ width, height, points: p, pointCount, lines: l, lineCount }) => {
    ctx.clearRect(0, 0, width, height);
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

/** → { kind: 'webgl' | 'canvas', paint(frame), canvas }. A lost WebGL context calls `lost`. */
export function painter(make, lost) {
  let canvas = make();
  try {
    const gl = canvas.getContext('webgl2', { alpha: true, antialias: true, premultipliedAlpha: true, powerPreference: 'low-power' });
    if (gl) {
      const paint = withGl(gl);
      canvas.addEventListener('webglcontextlost', (ev) => { ev.preventDefault(); lost(); });
      return { kind: 'webgl', paint, canvas, end: () => gl.getExtension('WEBGL_lose_context')?.loseContext() };
    }
  } catch (err) {
    console.info('The memory is drawn without WebGL', err);
  }
  canvas = make();
  return { kind: 'canvas', paint: withPlain(canvas.getContext('2d')), canvas, end: () => {} };
}
