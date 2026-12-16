#include "line_batch.h"
#include "pipeline.h"

#include <string>

static const char* kLineWGSL = R"wgsl(
struct LineInstanceData {
  pts: vec4f,
  color: vec4f,
  params: vec4f,
  joins: vec4f,
};
@group(1) @binding(0) var<storage, read> lines: array<LineInstanceData>;

struct VsOut {
  @builtin(position) pos: vec4f,
  @location(0) color: vec4f,
  @location(1) sideDist: f32,
  @location(2) halfThick: f32,
  @location(3) blur: f32,
};

@vertex fn vs(@builtin(vertex_index) vi: u32) -> VsOut {
  var corners = array<vec2f, 6>(
    vec2f(0.0, 0.0), vec2f(1.0, 0.0), vec2f(1.0, 1.0),
    vec2f(0.0, 0.0), vec2f(1.0, 1.0), vec2f(0.0, 1.0));
  let c = corners[vi % 6u];
  let in = lines[vi / 6u];

  let p0 = in.pts.xy * u.scale;
  let p1 = in.pts.zw * u.scale;
  let dp = p1 - p0;
  let len = length(dp);
  var dir = vec2f(1.0, 0.0);
  if (len > 0.001) { dir = dp / len; }
  let halfT = in.params.x * u.scale * 0.5;

  let blurPx = max(in.params.z, 0.0) * u.scale;
  let extent = halfT + 0.5 + blurPx * 1.15;
  let joined = in.params.y > 0.5;

  let base = mix(p0, p1, c.x);
  let side = c.y * 2.0 - 1.0;
  let normal = vec2f(-dir.y, dir.x);
  let join = mix(in.joins.xy, in.joins.zw, c.x);
  let edge = select(normal, join, joined);
  let px = base + edge * side * extent;
  let clip = vec2f(px.x / u.screen.x * 2.0 - 1.0, 1.0 - px.y / u.screen.y * 2.0);

  var out: VsOut;
  out.pos = vec4f(clip, 0.0, 1.0);

  out.color = vec4f(srgb_to_linear(in.color.x), srgb_to_linear(in.color.y),
                    srgb_to_linear(in.color.z), in.color.a);
  out.sideDist = side * extent;
  out.halfThick = halfT;
  out.blur = blurPx;
  return out;
}

@fragment fn fs(in: VsOut) -> @location(0) vec4f {

  var outA = in.color.a * clamp(in.halfThick - abs(in.sideDist) + 0.5, 0.0, 1.0);
  if (in.blur > 0.0) {

    let d = max(abs(in.sideDist) - in.halfThick, 0.0) / in.blur;
    let tail = clamp((1.15 - d) / 0.15, 0.0, 1.0);

    let gs = exp(-d * d * 2.6) * tail;
    let px = floor(in.pos.xy);
    let noise = fract(52.9829189 * fract(dot(px, vec2f(0.06711056, 0.00583715)))) - 0.5;
    var g = in.color.a * gs;
    if (kLinearBlend) {
      g = clamp(g * gs * (1.0 + noise * 0.09), 0.0, 1.0);
    } else {
      g = clamp(g + noise * 1.5 / 255.0, 0.0, 1.0);
    }
    outA = g;
  }
  return vec4f(in.color.rgb, outA);
}
)wgsl";

void LineBatch::init(WGPUDevice dev, WGPUTextureFormat format,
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

  std::string src = std::string(wgsl_common()) +
                    (blendInSrgb ? "const kLinearBlend = false;\n" : "const kLinearBlend = true;\n") + kLineWGSL;
  WGPUBindGroupLayout layouts[2] = {uniformLayout, storageLayout};
  pipeline = pipeline_vertex_pulled(dev, format, src.c_str(), "line", layouts, 2,
                                    blendInSrgb);
}

void LineBatch::upload(WGPUQueue queue, const LineInstance* data, uint32_t count) {
  if (count == 0) return;
  if (count > capacity) {
    if (instances) wgpuBufferRelease(instances);
    capacity = count + count / 2;
    WGPUBufferDescriptor desc = {};
    desc.size = sizeof(LineInstance) * capacity;
    desc.usage = WGPUBufferUsage_Storage | WGPUBufferUsage_CopyDst;
    instances = wgpuDeviceCreateBuffer(device, &desc);

    if (storageGroup) wgpuBindGroupRelease(storageGroup);
    WGPUBindGroupEntry entry = {};
    entry.binding = 0;
    entry.buffer = instances;
    entry.size = sizeof(LineInstance) * capacity;
    WGPUBindGroupDescriptor groupDesc = {};
    groupDesc.layout = storageLayout;
    groupDesc.entryCount = 1;
    groupDesc.entries = &entry;
    storageGroup = wgpuDeviceCreateBindGroup(device, &groupDesc);
  }
  wgpuQueueWriteBuffer(queue, instances, 0, data, sizeof(LineInstance) * count);
}

void LineBatch::draw(WGPURenderPassEncoder pass, uint32_t first, uint32_t count,
                     WGPURenderPipeline& lastPipe) const {
  if (count == 0) return;
  if (pipeline != lastPipe) {
    wgpuRenderPassEncoderSetPipeline(pass, pipeline);
    wgpuRenderPassEncoderSetBindGroup(pass, 1, storageGroup, 0, nullptr);
    lastPipe = pipeline;
  }

  wgpuRenderPassEncoderDraw(pass, 6 * count, 1, 6 * first, 0);
}
