#include "text_batch.h"
#include "glyph_atlas.h"
#include "pipeline.h"

#include <cstdio>
#include <string>

static const char* kTextVsWGSL = R"wgsl(
@group(1) @binding(0) var atlasTex: texture_2d<f32>;
@group(1) @binding(1) var atlasSmp: sampler;

struct GlyphInstanceData {
  dst: vec4f,
  uv: vec4f,
  color: vec4f,
  params: vec4f,
};
@group(2) @binding(0) var<storage, read> glyphs: array<GlyphInstanceData>;

struct VsOut {
  @builtin(position) pos: vec4f,
  @location(0) uv: vec2f,
  @location(1) color: vec4f,
  @location(2) soft: f32,
};

@vertex fn vs(@builtin(vertex_index) vi: u32) -> VsOut {
  var corners = array<vec2f, 6>(
    vec2f(0.0, 0.0), vec2f(1.0, 0.0), vec2f(1.0, 1.0),
    vec2f(0.0, 0.0), vec2f(1.0, 1.0), vec2f(0.0, 1.0));
  let c = corners[vi % 6u];
  let in = glyphs[vi / 6u];
  let px = (in.dst.xy + c * in.dst.zw) * u.scale;
  let clip = vec2f(px.x / u.screen.x * 2.0 - 1.0, 1.0 - px.y / u.screen.y * 2.0);

  var out: VsOut;
  out.pos = vec4f(clip, 0.0, 1.0);
  out.uv = in.uv.xy + c * in.uv.zw;

  out.color = vec4f(srgb_to_linear(in.color.x), srgb_to_linear(in.color.y),
                    srgb_to_linear(in.color.z), in.color.a);
  out.soft = in.params.x;
  return out;
}
)wgsl";

#ifndef LT_TEXT_BITMAP
static const char* kTextFsWGSL = R"wgsl(
@fragment fn fs(in: VsOut) -> @location(0) vec4f {
  let s = textureSample(atlasTex, atlasSmp, in.uv);

  let mn = min(min(s.r, s.g), s.b);
  let mx = max(max(s.r, s.g), s.b);
  let sd = (s.r + s.g + s.b - mn - mx - kOnedge) * kInvPds;

  let aa = max(fwidth(sd), kMinAa);
  var cov: f32;
  if (in.soft > 0.0) {

    cov = clamp(sd / in.soft + 0.5, 0.0, 1.0);
  } else {

    cov = clamp((sd + aa * 0.06) / (aa * 0.85) + 0.5, 0.0, 1.0);
    if (kSrgbBlend) {

      let lum = dot(in.color.rgb, vec3f(0.2126, 0.7152, 0.0722));
      cov = pow(cov, mix(1.0, 0.7, smoothstep(0.05, 0.5, lum)));
    }
  }
  return vec4f(in.color.rgb, in.color.a * cov);
}
)wgsl";
#else

static const char* kTextFsWGSL = R"wgsl(
@fragment fn fs(in: VsOut) -> @location(0) vec4f {
  let cov = textureSample(atlasTex, atlasSmp, in.uv).r;
  return vec4f(in.color.rgb, in.color.a * cov);
}
)wgsl";
#endif

void TextBatch::init(WGPUDevice dev, WGPUTextureFormat format,
                     WGPUBindGroupLayout uniformLayout, WGPUTextureView atlasView,
                     WGPUSampler atlasSampler, bool blendInSrgb) {
  device = dev;

  WGPUBindGroupLayoutEntry texEntry = {};
  texEntry.binding = 0;
  texEntry.visibility = WGPUShaderStage_Fragment;
  texEntry.texture.sampleType = WGPUTextureSampleType_Float;
  texEntry.texture.viewDimension = WGPUTextureViewDimension_2D;

  WGPUBindGroupLayoutEntry smpEntry = {};
  smpEntry.binding = 1;
  smpEntry.visibility = WGPUShaderStage_Fragment;
  smpEntry.sampler.type = WGPUSamplerBindingType_Filtering;

  WGPUBindGroupLayoutEntry entries[2] = {texEntry, smpEntry};
  WGPUBindGroupLayoutDescriptor layoutDesc = {};
  layoutDesc.entryCount = 2;
  layoutDesc.entries = entries;
  atlasLayout = wgpuDeviceCreateBindGroupLayout(dev, &layoutDesc);

  WGPUBindGroupLayoutEntry storageEntry = {};
  storageEntry.binding = 0;
  storageEntry.visibility = WGPUShaderStage_Vertex;
  storageEntry.buffer.type = WGPUBufferBindingType_ReadOnlyStorage;
  WGPUBindGroupLayoutDescriptor storageDesc = {};
  storageDesc.entryCount = 1;
  storageDesc.entries = &storageEntry;
  storageLayout = wgpuDeviceCreateBindGroupLayout(dev, &storageDesc);

  char consts[128];
  snprintf(consts, sizeof(consts),
           "const kOnedge: f32 = %.9f;\nconst kInvPds: f32 = %.9f;\n"
           "const kMinAa: f32 = %.9f;\n",
           128.0 / 255.0,
           (double)(GlyphAtlas::kSdfRange * GlyphAtlas::kOversample) * 255.0 / 127.0,
           (double)GlyphAtlas::kOversample);
  std::string src = std::string(wgsl_common()) + consts +
                    (blendInSrgb ? "const kSrgbBlend = true;\n" : "const kSrgbBlend = false;\n") +
                    kTextVsWGSL + kTextFsWGSL;
  WGPUBindGroupLayout layouts[3] = {uniformLayout, atlasLayout, storageLayout};
  pipeline = pipeline_vertex_pulled(dev, format, src.c_str(), "text", layouts, 3,
                                    blendInSrgb);

  setAtlas(atlasView, atlasSampler);
}

void TextBatch::setAtlas(WGPUTextureView view, WGPUSampler sampler) {
  if (atlasGroup) wgpuBindGroupRelease(atlasGroup);

  WGPUBindGroupEntry entries[2] = {};
  entries[0].binding = 0;
  entries[0].textureView = view;
  entries[1].binding = 1;
  entries[1].sampler = sampler;

  WGPUBindGroupDescriptor desc = {};
  desc.layout = atlasLayout;
  desc.entryCount = 2;
  desc.entries = entries;
  atlasGroup = wgpuDeviceCreateBindGroup(device, &desc);
}

void TextBatch::upload(WGPUQueue queue, const GlyphInstance* shadows, uint32_t shadowCount,
                       const GlyphInstance* texts, uint32_t textCount) {
  uint32_t total = shadowCount + textCount;
  if (total == 0) return;
  if (total > capacity) {
    if (instances) wgpuBufferRelease(instances);
    capacity = total + total / 2;
    WGPUBufferDescriptor desc = {};
    desc.size = sizeof(GlyphInstance) * capacity;
    desc.usage = WGPUBufferUsage_Storage | WGPUBufferUsage_CopyDst;
    instances = wgpuDeviceCreateBuffer(device, &desc);

    if (storageGroup) wgpuBindGroupRelease(storageGroup);
    WGPUBindGroupEntry entry = {};
    entry.binding = 0;
    entry.buffer = instances;
    entry.size = sizeof(GlyphInstance) * capacity;
    WGPUBindGroupDescriptor groupDesc = {};
    groupDesc.layout = storageLayout;
    groupDesc.entryCount = 1;
    groupDesc.entries = &entry;
    storageGroup = wgpuDeviceCreateBindGroup(device, &groupDesc);
  }
  if (shadowCount)
    wgpuQueueWriteBuffer(queue, instances, 0, shadows,
                         sizeof(GlyphInstance) * shadowCount);
  if (textCount)
    wgpuQueueWriteBuffer(queue, instances, sizeof(GlyphInstance) * shadowCount, texts,
                         sizeof(GlyphInstance) * textCount);
}

void TextBatch::draw(WGPURenderPassEncoder pass, uint32_t first, uint32_t count,
                     WGPURenderPipeline& lastPipe) const {
  if (count == 0) return;
  if (pipeline != lastPipe) {
    wgpuRenderPassEncoderSetPipeline(pass, pipeline);

    wgpuRenderPassEncoderSetBindGroup(pass, 1, atlasGroup, 0, nullptr);
    wgpuRenderPassEncoderSetBindGroup(pass, 2, storageGroup, 0, nullptr);
    lastPipe = pipeline;
  }

  wgpuRenderPassEncoderDraw(pass, 6 * count, 1, 6 * first, 0);
}
