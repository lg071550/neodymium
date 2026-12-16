#include "scene_fx.h"
#include "pipeline.h"

#include <algorithm>
#include <string>

struct FieldUniforms {
  float base[4];
  float plus[4];
  float minus[4];
  float misc[4];
  float poles[SceneField::kPoles][4];
  float slabs[SceneField::kSlabs][4];
  float slabStyle[SceneField::kSlabs][4];
};

static const char* kFieldWGSL = R"wgsl(
struct FieldU {
  base: vec4f,
  plus: vec4f,
  minus: vec4f,
  misc: vec4f,
  poles: array<vec4f, 6>,
  slabs: array<vec4f, 12>,
  slabStyle: array<vec4f, 12>,
};
@group(1) @binding(0) var<uniform> f: FieldU;

const TAU: f32 = 6.2831853;
const N0: f32 = 4.0;
const QSTEP: f32 = 0.5;

@vertex fn vs(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4f {
  let p = vec2f(f32((vi << 1u) & 2u), f32(vi & 2u));
  return vec4f(p * 2.0 - 1.0, 0.0, 1.0);
}

fn hash1(v: f32) -> f32 {
  return fract(sin(v * 127.1 + 0.7) * 43758.5453);
}

fn bead(x: f32) -> f32 {
  return pow(0.5 + 0.5 * cos(TAU * x), 14.0);
}

fn strand(s: f32, ph: f32, rate: f32, nf: f32, fr: f32, soft: f32, bg: f32) -> f32 {
  let idx = floor(s + 0.5);
  let dpx = abs(s - idx) / rate;
  let odd = fract(idx * 0.5) > 0.25;
  let keep = fract(idx * 0.25) < 0.125;
  let core = exp(-(dpx * dpx) / (soft * soft));

  let id = fract(idx / (nf * QSTEP));
  let iq = floor(id * 4096.0 + 0.5);
  let h = hash1(iq - 4096.0 * floor(iq / 4096.0));
  let run = f.plus.a * (0.6 + 0.8 * h) - h * 9.0;
  let b = mix(bead(ph * 0.0061 * nf - run), bead(ph * 0.0122 * nf - run), fr);
  let body = 0.30 + select(0.0, 0.16 * (1.0 - fr), keep);
  return core * select(1.0, fr, odd) * (body + f.misc.y * bg * 1.25 * b * (0.35 + 0.65 * h));
}

@fragment fn fs(@builtin(position) pos: vec4f) -> @location(0) vec4f {
  let p = pos.xy / u.scale;
  let k = f.base.a;

  var psi = 0.0;
  var phi = 0.0;
  var tone = 0.0;
  var g = vec2f(0.0);
  var calm = 1.0;
  let np = i32(f.misc.z);
  for (var i = 0; i < np; i = i + 1) {
    let pole = f.poles[i];
    let d = p - pole.xy;
    let r2 = dot(d, d) + 0.001;
    let lr = 0.5 * log(r2);
    psi += pole.z * atan2(d.y, d.x);
    phi += pole.z * lr;
    tone += pole.z * pole.w * lr;
    g += pole.z * d / r2;
    calm *= smoothstep(14.0, 94.0, sqrt(r2));
  }
  let e = max(length(g), 1e-7);

  var sd = 1e9;
  var n = vec2f(0.0);
  var under = 1.0;
  var frost = 0.8;
  var beads = 1.0;
  let ns = i32(f.misc.w);
  for (var i = 0; i < ns; i = i + 1) {
    let s = f.slabs[i];
    let c = s.xy + s.zw * 0.5;
    let rad = min(f.slabStyle[i].x, min(s.z, s.w) * 0.5);
    let q = abs(p - c) - (s.zw * 0.5 - vec2f(rad));
    let o = max(q, vec2f(0.0));
    let l = length(o);
    let d = l + min(max(q.x, q.y), 0.0) - rad;
    if (d < sd) {
      sd = d;
      let axis = select(vec2f(0.0, 1.0), vec2f(1.0, 0.0), q.x > q.y);
      n = select(axis, o / max(l, 1e-5), l > 0.0) * sign(p - c);
      under = f.slabStyle[i].y;
      frost = f.slabStyle[i].z;
      beads = f.slabStyle[i].w;
    }
  }
  let inside = sd < 0.0;
  let edge = 1.0 - clamp(-sd / 9.0, 0.0, 1.0);
  let lens = select(0.0, edge * edge, inside);

  let soft = select(0.8, mix(max(frost, 0.8), 1.4, lens * 0.8), inside);
  let amp = select(1.0, under, inside);
  let bg = select(1.0, beads, inside);

  let lam = log2(TAU / (N0 * e * f.misc.x));
  let oct = clamp(floor(lam), 0.0, 9.0);
  var fr = clamp(lam - oct, 0.0, 1.0);
  fr = fr * fr * (3.0 - 2.0 * fr);
  let nf = N0 * exp2(oct + 1.0);
  let rate = e * nf / TAU;

  let across = vec2f(-g.y, g.x);
  let s0 = psi * nf / TAU;
  let ds = dot(across, n) * nf / TAU * lens;
  let dp = dot(g, n) * lens;
  let lit = vec3f(strand(s0 + ds * 10.0, phi + dp * 10.0, rate, nf, fr, soft, bg),
                  strand(s0 + ds * 13.0, phi + dp * 13.0, rate, nf, fr, soft, bg),
                  strand(s0 + ds * 16.0, phi + dp * 16.0, rate, nf, fr, soft, bg)) * (calm * amp);

  let hue = mix(f.plus.rgb, f.minus.rgb, 0.5 + 0.5 * tanh(tone * 1.5));
  var col = f.base.rgb + hue * (0.03 + lit * 0.8) * k;
  if (f.minus.a > 0.5) {
    col = mix(f.base.rgb, hue, clamp((vec3f(0.035) + lit * 0.5) * k, vec3f(0.0), vec3f(1.0)));
  }

  let px = floor(pos.xy);
  let dither = fract(52.9829189 * fract(dot(px, vec2f(0.06711056, 0.00583715)))) - 0.5;
  return vec4f(col + vec3f(dither / 255.0), 1.0);
}
)wgsl";

void SceneFx::init(WGPUDevice device, WGPUTextureFormat format, WGPUBindGroupLayout uniformLayout) {
  WGPUBindGroupLayoutEntry entry = {};
  entry.binding = 0;
  entry.visibility = WGPUShaderStage_Fragment;
  entry.buffer.type = WGPUBufferBindingType_Uniform;
  entry.buffer.minBindingSize = sizeof(FieldUniforms);
  WGPUBindGroupLayoutDescriptor layoutDesc = {};
  layoutDesc.entryCount = 1;
  layoutDesc.entries = &entry;
  m_layout = wgpuDeviceCreateBindGroupLayout(device, &layoutDesc);

  WGPUBufferDescriptor bufDesc = {};
  bufDesc.size = sizeof(FieldUniforms);
  bufDesc.usage = WGPUBufferUsage_Uniform | WGPUBufferUsage_CopyDst;
  m_uniforms = wgpuDeviceCreateBuffer(device, &bufDesc);

  WGPUBindGroupEntry groupEntry = {};
  groupEntry.binding = 0;
  groupEntry.buffer = m_uniforms;
  groupEntry.size = sizeof(FieldUniforms);
  WGPUBindGroupDescriptor groupDesc = {};
  groupDesc.layout = m_layout;
  groupDesc.entryCount = 1;
  groupDesc.entries = &groupEntry;
  m_group = wgpuDeviceCreateBindGroup(device, &groupDesc);

  std::string src = std::string(wgsl_common()) + kFieldWGSL;
  WGPUBindGroupLayout layouts[2] = {uniformLayout, m_layout};
  m_pipeline = pipeline_vertex_pulled(device, format, src.c_str(), "scene-field", layouts, 2, false);
}

void SceneFx::draw(WGPUQueue queue, WGPURenderPassEncoder pass, const SceneField& field) {
  if (!m_pipeline || field.strength <= 0.0f) return;
  FieldUniforms fu{};
  for (int i = 0; i < 3; ++i) {
    fu.base[i] = field.base[i];
    fu.plus[i] = field.plus[i];
    fu.minus[i] = field.minus[i];
  }
  fu.base[3] = field.strength;
  fu.plus[3] = field.phase;
  fu.minus[3] = field.light ? 1.0f : 0.0f;
  const int np = std::clamp(field.poleCount, 0, (int)SceneField::kPoles);
  const int ns = std::clamp(field.slabCount, 0, (int)SceneField::kSlabs);
  fu.misc[0] = std::max(8.0f, field.spacing);
  fu.misc[1] = field.beads;
  fu.misc[2] = (float)np;
  fu.misc[3] = (float)ns;
  for (int i = 0; i < np; ++i)
    for (int c = 0; c < 4; ++c) fu.poles[i][c] = field.poles[i][c];
  for (int i = 0; i < ns; ++i)
    for (int c = 0; c < 4; ++c) {
      fu.slabs[i][c] = field.slabs[i][c];
      fu.slabStyle[i][c] = field.slabStyle[i][c];
    }
  wgpuQueueWriteBuffer(queue, m_uniforms, 0, &fu, sizeof(fu));
  wgpuRenderPassEncoderSetPipeline(pass, m_pipeline);
  wgpuRenderPassEncoderSetBindGroup(pass, 1, m_group, 0, nullptr);
  wgpuRenderPassEncoderDraw(pass, 3, 1, 0, 0);
}
