#include "image_batch.h"
#include "pipeline.h"

#include <algorithm>
#include <string>
#include <vector>

static const char* kImageWGSL = R"wgsl(
@group(1) @binding(0) var imageTex: texture_2d<f32>;
@group(1) @binding(1) var imageSmp: sampler;

struct ImageInstanceData {
  dst: vec4f,
  uv: vec4f,
  color: vec4f,
  params: vec4f,
};
@group(2) @binding(0) var<storage, read> images: array<ImageInstanceData>;

struct VsOut {
  @builtin(position) pos: vec4f,
  @location(0) uv: vec2f,
  @location(1) color: vec4f,
  @location(2) local: vec2f,
  @location(3) size: vec2f,
  @location(4) radius: f32,
};

@vertex fn vs(@builtin(vertex_index) vi: u32) -> VsOut {
  var corners = array<vec2f, 6>(
    vec2f(0.0, 0.0), vec2f(1.0, 0.0), vec2f(1.0, 1.0),
    vec2f(0.0, 0.0), vec2f(1.0, 1.0), vec2f(0.0, 1.0));
  let c = corners[vi % 6u];
  let in = images[vi / 6u];
  let px = (in.dst.xy + c * in.dst.zw) * u.scale;
  let clip = vec2f(px.x / u.screen.x * 2.0 - 1.0, 1.0 - px.y / u.screen.y * 2.0);

  var out: VsOut;
  out.pos = vec4f(clip, 0.0, 1.0);
  out.uv = in.uv.xy + c * in.uv.zw;
  out.color = in.color;
  out.local = c * in.dst.zw * u.scale;
  out.size = in.dst.zw * u.scale;
  out.radius = in.params.x * u.scale;
  return out;
}

@fragment fn fs(in: VsOut) -> @location(0) vec4f {
  let t = textureSample(imageTex, imageSmp, in.uv);

  let r = min(in.radius, min(in.size.x, in.size.y) * 0.5);
  let q = abs(in.local - in.size * 0.5) - (in.size * 0.5 - vec2f(r));
  let d = length(max(q, vec2f(0.0))) + min(max(q.x, q.y), 0.0) - r;
  let mask = clamp(0.5 - d, 0.0, 1.0);

  let rgb = vec3f(srgb_to_linear(t.r), srgb_to_linear(t.g), srgb_to_linear(t.b)) * in.color.rgb;
  return vec4f(rgb, t.a * in.color.a * mask);
}
)wgsl";

void ImageBatch::init(WGPUDevice dev, WGPUTextureFormat format,
                      WGPUBindGroupLayout uniformLayout, bool blendInSrgb) {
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
  texLayout = wgpuDeviceCreateBindGroupLayout(dev, &layoutDesc);

  WGPUBindGroupLayoutEntry storageEntry = {};
  storageEntry.binding = 0;
  storageEntry.visibility = WGPUShaderStage_Vertex;
  storageEntry.buffer.type = WGPUBufferBindingType_ReadOnlyStorage;
  WGPUBindGroupLayoutDescriptor storageDesc = {};
  storageDesc.entryCount = 1;
  storageDesc.entries = &storageEntry;
  storageLayout = wgpuDeviceCreateBindGroupLayout(dev, &storageDesc);

  std::string src = std::string(wgsl_common()) + kImageWGSL;
  WGPUBindGroupLayout layouts[3] = {uniformLayout, texLayout, storageLayout};
  pipeline = pipeline_vertex_pulled(dev, format, src.c_str(), "image", layouts, 3, blendInSrgb);

  WGPUSamplerDescriptor sd = {};
  sd.addressModeU = WGPUAddressMode_ClampToEdge;
  sd.addressModeV = WGPUAddressMode_ClampToEdge;
  sd.addressModeW = WGPUAddressMode_ClampToEdge;
  sd.magFilter = WGPUFilterMode_Linear;
  sd.minFilter = WGPUFilterMode_Linear;
  sd.mipmapFilter = WGPUMipmapFilterMode_Linear;
  sd.lodMinClamp = 0.0f;
  sd.lodMaxClamp = 32.0f;
  sd.maxAnisotropy = 1;
  sampler = wgpuDeviceCreateSampler(dev, &sd);
}

static std::vector<uint8_t> halve(const std::vector<uint8_t>& src, int w, int h, int& ow, int& oh) {
  ow = std::max(1, w / 2);
  oh = std::max(1, h / 2);
  std::vector<uint8_t> out((size_t)ow * oh * 4);
  for (int y = 0; y < oh; ++y) {
    for (int x = 0; x < ow; ++x) {
      unsigned rgb[3] = {0, 0, 0}, a = 0;
      for (int k = 0; k < 4; ++k) {
        int sx = std::min(w - 1, x * 2 + (k & 1)), sy = std::min(h - 1, y * 2 + (k >> 1));
        const uint8_t* p = &src[((size_t)sy * w + sx) * 4];
        for (int c = 0; c < 3; ++c) rgb[c] += (unsigned)p[c] * p[3];
        a += p[3];
      }
      uint8_t* o = &out[((size_t)y * ow + x) * 4];
      for (int c = 0; c < 3; ++c) o[c] = a ? (uint8_t)((rgb[c] + a / 2) / a) : 0;
      o[3] = (uint8_t)((a + 2) / 4);
    }
  }
  return out;
}

void ImageBatch::setAtlas(WGPUQueue queue, const uint8_t* rgba, int w, int h) {
  if (!device || !rgba || w <= 0 || h <= 0) return;
  if (texGroup) { wgpuBindGroupRelease(texGroup); texGroup = nullptr; }
  if (view) { wgpuTextureViewRelease(view); view = nullptr; }
  if (texture) { wgpuTextureRelease(texture); texture = nullptr; }

  const uint32_t levels = (w >= 8 && h >= 8) ? 4 : 1;
  WGPUTextureDescriptor td = {};
  td.usage = WGPUTextureUsage_TextureBinding | WGPUTextureUsage_CopyDst;
  td.dimension = WGPUTextureDimension_2D;
  td.size = {(uint32_t)w, (uint32_t)h, 1};
  td.format = WGPUTextureFormat_RGBA8Unorm;
  td.mipLevelCount = levels;
  td.sampleCount = 1;
  texture = wgpuDeviceCreateTexture(device, &td);

  std::vector<uint8_t> level(rgba, rgba + (size_t)w * h * 4);
  int lw = w, lh = h;
  for (uint32_t i = 0; i < levels; ++i) {
    WGPUTexelCopyTextureInfo dst = {};
    dst.texture = texture;
    dst.mipLevel = i;
    dst.aspect = WGPUTextureAspect_All;
    WGPUTexelCopyBufferLayout layout = {};
    layout.bytesPerRow = (uint32_t)lw * 4;
    layout.rowsPerImage = (uint32_t)lh;
    WGPUExtent3D extent = {(uint32_t)lw, (uint32_t)lh, 1};
    wgpuQueueWriteTexture(queue, &dst, level.data(), level.size(), &layout, &extent);
    if (i + 1 < levels) {
      int nw, nh;
      level = halve(level, lw, lh, nw, nh);
      lw = nw;
      lh = nh;
    }
  }
  view = wgpuTextureCreateView(texture, nullptr);

  WGPUBindGroupEntry entries[2] = {};
  entries[0].binding = 0;
  entries[0].textureView = view;
  entries[1].binding = 1;
  entries[1].sampler = sampler;
  WGPUBindGroupDescriptor desc = {};
  desc.layout = texLayout;
  desc.entryCount = 2;
  desc.entries = entries;
  texGroup = wgpuDeviceCreateBindGroup(device, &desc);
}

void ImageBatch::upload(WGPUQueue queue, const ImageInstance* data, uint32_t count) {
  if (count == 0) return;
  if (count > capacity) {
    if (instances) wgpuBufferRelease(instances);
    capacity = count + count / 2;
    WGPUBufferDescriptor desc = {};
    desc.size = sizeof(ImageInstance) * capacity;
    desc.usage = WGPUBufferUsage_Storage | WGPUBufferUsage_CopyDst;
    instances = wgpuDeviceCreateBuffer(device, &desc);

    if (storageGroup) wgpuBindGroupRelease(storageGroup);
    WGPUBindGroupEntry entry = {};
    entry.binding = 0;
    entry.buffer = instances;
    entry.size = sizeof(ImageInstance) * capacity;
    WGPUBindGroupDescriptor groupDesc = {};
    groupDesc.layout = storageLayout;
    groupDesc.entryCount = 1;
    groupDesc.entries = &entry;
    storageGroup = wgpuDeviceCreateBindGroup(device, &groupDesc);
  }
  wgpuQueueWriteBuffer(queue, instances, 0, data, sizeof(ImageInstance) * count);
}

void ImageBatch::draw(WGPURenderPassEncoder pass, uint32_t first, uint32_t count,
                      WGPURenderPipeline& lastPipe) const {
  if (count == 0 || !texGroup || !storageGroup) return;
  if (pipeline != lastPipe) {
    wgpuRenderPassEncoderSetPipeline(pass, pipeline);
    wgpuRenderPassEncoderSetBindGroup(pass, 1, texGroup, 0, nullptr);
    wgpuRenderPassEncoderSetBindGroup(pass, 2, storageGroup, 0, nullptr);
    lastPipe = pipeline;
  }
  wgpuRenderPassEncoderDraw(pass, 6 * count, 1, 6 * first, 0);
}
