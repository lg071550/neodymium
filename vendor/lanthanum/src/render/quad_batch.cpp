#include "quad_batch.h"
#include "pipeline.h"

#include <string>

static const char* kQuadWGSL = R"wgsl(
struct QuadInstanceData {
  rect: vec4f,
  color: vec4f,
  params: vec4f,
  color2: vec4f,
  params2: vec4f,
};
@group(1) @binding(0) var<storage, read> quads: array<QuadInstanceData>;

struct VsOut {
  @builtin(position) pos: vec4f,
  @location(0) color: vec4f,
  @location(1) local: vec2f,
  @location(2) size: vec2f,
  @location(3) radius: f32,
  @location(4) border: f32,
  @location(5) soft: f32,
  @location(6) invSoft: f32,
  @location(7) dither: f32,
  @location(8) world: vec2f,
  @location(9) trapX: vec2f,
  @location(10) trapTop: vec2f,
  @location(11) trapBot: vec2f,
  @location(12) trapMode: f32,
  @location(13) color2: vec4f,
  @location(14) radial: vec3f,
};

@vertex fn vs(@builtin(vertex_index) vi: u32) -> VsOut {
  var corners = array<vec2f, 6>(
    vec2f(0.0, 0.0), vec2f(1.0, 0.0), vec2f(1.0, 1.0),
    vec2f(0.0, 0.0), vec2f(1.0, 1.0), vec2f(0.0, 1.0));
  let c = corners[vi % 6u];
  let in = quads[vi / 6u];
  let isTrap = in.params2.x > 1.5 && in.params2.x < 2.5;
  let isRadial = in.params2.x > 2.5;

  var geomXY = vec2f(0.0);
  var geomWH = vec2f(0.0);
  var inflate = 0.0;
  var world = vec2f(0.0);
  if (isTrap) {

    let x0 = in.rect.x;
    let x1 = in.rect.z;
    let yT0 = in.rect.y;
    let yT1 = in.rect.w;
    let yB0 = in.params2.z;
    let yB1 = in.params2.w;
    let top = mix(vec2f(x0, yT0), vec2f(x1, yT1), c.x);
    let bot = mix(vec2f(x0, yB0), vec2f(x1, yB1), c.x);
    world = mix(top, bot, c.y);
  } else {

    inflate = in.params.w;
    geomXY = in.rect.xy - vec2f(inflate);
    geomWH = in.rect.zw + vec2f(inflate * 2.0);
    world = geomXY + c * geomWH;
  }
  let px = world * u.scale;
  let clip = vec2f(px.x / u.screen.x * 2.0 - 1.0, 1.0 - px.y / u.screen.y * 2.0);
  var out: VsOut;
  out.pos = vec4f(clip, 0.0, 1.0);

  let c1 = vec4f(srgb_to_linear(in.color.x), srgb_to_linear(in.color.y),
                 srgb_to_linear(in.color.z), in.color.a);
  let c2 = vec4f(srgb_to_linear(in.color2.x), srgb_to_linear(in.color2.y),
                 srgb_to_linear(in.color2.z), in.color2.a);

  let t = select(c.x, c.y, in.params2.x > 0.5 && in.params2.x < 1.5);
  out.color = select(vec4f(mix(c1.rgb, c2.rgb, t), mix(c1.a, c2.a, t)), c1, isRadial);
  out.color2 = c2;
  out.radial = vec3f(select(0.0, 1.0, isRadial), in.params2.z, in.params2.w);
  out.local = c * geomWH * u.scale - vec2f(inflate * u.scale);
  if (isTrap) {
    out.size = geomWH * u.scale;
  } else {
    out.size = in.rect.zw * u.scale;
  }
  out.radius = in.params.x * u.scale;
  out.border = in.params.y * u.scale;
  let softPx = in.params.z * u.scale;
  out.soft = softPx;
  out.invSoft = 1.0 / max(softPx, 1e-6);
  out.dither = in.params2.y;
  out.world = world;
  if (isTrap) {
    out.trapX = vec2f(in.rect.x, in.rect.z);
    out.trapTop = vec2f(in.rect.y, in.rect.w);
    out.trapBot = in.params2.zw;
    out.trapMode = 1.0;
  } else {
    out.trapX = vec2f(0.0);
    out.trapTop = vec2f(0.0);
    out.trapBot = vec2f(0.0);
    out.trapMode = select(0.0, 1.0, in.params2.z > 0.5 && !isRadial);
  }
  return out;
}

@fragment fn fs(in: VsOut) -> @location(0) vec4f {
  var a: f32;
  if (in.trapMode > 0.5) {

    a = 1.0;
  } else {
  let r = min(in.radius, min(in.size.x, in.size.y) * 0.5);
  let b = in.size * 0.5 - vec2f(r);
  let q = abs(in.local - in.size * 0.5) - b;

  var d = max(q.x, q.y);
  if (q.x > 0.0 && q.y > 0.0) { d = length(q); }
  d -= r;

  if (in.soft > 0.5) {

    let t = clamp(1.0 - d * in.invSoft, 0.0, 1.0);
    a = t * t * (3.0 - 2.0 * t);
  } else {
    a = clamp(0.5 - d, 0.0, 1.0);
    if (in.border > 0.0) {

      a -= clamp(0.5 - (d + in.border), 0.0, 1.0);
    }
  }
  }
  var col = in.color;
  if (in.radial.x > 0.5) {
    let e = length(in.local / max(in.size, vec2f(1e-4)) * 2.0 - 1.0);
    let rt = clamp((e - in.radial.y) / max(in.radial.z - in.radial.y, 1e-4), 0.0, 1.0);
    col = mix(in.color, in.color2, rt);
  }
  var alpha = col.a * a;
  if (in.dither > 0.0 && alpha > 0.0 && alpha < 1.0) {

    let px = floor(in.pos.xy);
    let noise = fract(52.9829189 * fract(dot(px, vec2f(0.06711056, 0.00583715)))) - 0.5;
    alpha = clamp(alpha + noise * in.dither / 255.0, 0.0, 1.0);
  }
  return vec4f(col.rgb, alpha);
}
)wgsl";

void QuadBatch::init(WGPUDevice dev, WGPUTextureFormat format,
                     WGPUBindGroupLayout uniformLayout, bool blendInSrgb) {
  device = dev;

  WGPUBindGroupLayoutEntry entry = {};
  entry.binding = 0;
  entry.visibility = WGPUShaderStage_Vertex;
  entry.buffer.type = WGPUBufferBindingType_ReadOnlyStorage;
  WGPUBindGroupLayoutDescriptor layoutDesc = {};
  layoutDesc.entryCount = 1;
  layoutDesc.entries = &entry;
  storageLayout = wgpuDeviceCreateBindGroupLayout(dev, &layoutDesc);

  std::string src = std::string(wgsl_common()) + kQuadWGSL;

  if (!blendInSrgb) {
    const std::string a = "alpha = clamp(alpha + noise * in.dither / 255.0, 0.0, 1.0);";
    size_t at = src.find(a);
    if (at != std::string::npos) src.replace(at, a.size(), "alpha = clamp(alpha * (1.0 + noise * in.dither * 0.06), 0.0, 1.0);");
  }
  WGPUBindGroupLayout layouts[2] = {uniformLayout, storageLayout};
  pipeline = pipeline_vertex_pulled(dev, format, src.c_str(), "quad", layouts, 2,
                                    blendInSrgb);
}

void QuadBatch::upload(WGPUQueue queue, const QuadInstance* data, uint32_t count) {
  if (count == 0) return;
  if (count > capacity) {
    if (instances) wgpuBufferRelease(instances);
    capacity = count + count / 2;
    WGPUBufferDescriptor desc = {};
    desc.size = sizeof(QuadInstance) * capacity;
    desc.usage = WGPUBufferUsage_Storage | WGPUBufferUsage_CopyDst;
    instances = wgpuDeviceCreateBuffer(device, &desc);

    if (storageGroup) wgpuBindGroupRelease(storageGroup);
    WGPUBindGroupEntry entry = {};
    entry.binding = 0;
    entry.buffer = instances;
    entry.size = sizeof(QuadInstance) * capacity;
    WGPUBindGroupDescriptor groupDesc = {};
    groupDesc.layout = storageLayout;
    groupDesc.entryCount = 1;
    groupDesc.entries = &entry;
    storageGroup = wgpuDeviceCreateBindGroup(device, &groupDesc);
  }
  wgpuQueueWriteBuffer(queue, instances, 0, data, sizeof(QuadInstance) * count);
}

void QuadBatch::draw(WGPURenderPassEncoder pass, uint32_t first, uint32_t count,
                     WGPURenderPipeline& lastPipe) const {
  if (count == 0) return;
  if (pipeline != lastPipe) {
    wgpuRenderPassEncoderSetPipeline(pass, pipeline);

    wgpuRenderPassEncoderSetBindGroup(pass, 1, storageGroup, 0, nullptr);
    lastPipe = pipeline;
  }

  wgpuRenderPassEncoderDraw(pass, 6 * count, 1, 6 * first, 0);
}
