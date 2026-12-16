#include "effects.h"
#include "pipeline.h"

#include <algorithm>
#include <cmath>
#include <cstring>
#include <string>

static constexpr uint32_t kSlot = 256;

struct BlurUniforms {
  float texel[2];
  float dir[2];
  float sigma;
  float radius;
  float pad[2];
};

struct PostUniforms {
  float grain, vignette, cx, cy;
  float rx, ry, start, scale;
  float bloom, pad0, pad1, pad2;
};

struct BrightUniforms {
  float texel[2];
  float threshold, knee;
};

static const char* kFullscreenVs = R"wgsl(
struct FsOut { @builtin(position) pos: vec4f, @location(0) uv: vec2f };
@vertex fn vs(@builtin(vertex_index) vi: u32) -> FsOut {
  let p = vec2f(f32((vi << 1u) & 2u), f32(vi & 2u));
  var o: FsOut;
  o.pos = vec4f(p * 2.0 - 1.0, 0.0, 1.0);
  o.uv = vec2f(p.x, 1.0 - p.y);
  return o;
}
)wgsl";

static const char* kBlurFs = R"wgsl(
struct BlurU { texel: vec2f, dir: vec2f, sigma: f32, radius: f32, pad0: f32, pad1: f32 };
@group(1) @binding(0) var src: texture_2d<f32>;
@group(1) @binding(1) var smp: sampler;
@group(1) @binding(2) var<uniform> bu: BlurU;
@fragment fn fs(in: FsOut) -> @location(0) vec4f {
  let r = i32(bu.radius);
  let k = -0.5 / max(bu.sigma * bu.sigma, 1e-4);
  var acc = vec3f(0.0);
  var wsum = 0.0;
  for (var i = -r; i <= r; i = i + 1) {
    let fi = f32(i);
    let w = exp(fi * fi * k);
    acc += textureSampleLevel(src, smp, in.uv + bu.dir * bu.texel * fi, 0.0).rgb * w;
    wsum += w;
  }
  return vec4f(acc / wsum, 1.0);
}
)wgsl";

static const char* kBrightFs = R"wgsl(
struct BrightU { texel: vec2f, threshold: f32, knee: f32 };
@group(1) @binding(0) var src: texture_2d<f32>;
@group(1) @binding(1) var smp: sampler;
@group(1) @binding(2) var<uniform> br: BrightU;
@fragment fn fs(in: FsOut) -> @location(0) vec4f {
  let o = br.texel;
  let c = 0.25 * (textureSampleLevel(src, smp, in.uv + vec2f(-o.x, -o.y), 0.0).rgb +
                  textureSampleLevel(src, smp, in.uv + vec2f( o.x, -o.y), 0.0).rgb +
                  textureSampleLevel(src, smp, in.uv + vec2f(-o.x,  o.y), 0.0).rgb +
                  textureSampleLevel(src, smp, in.uv + vec2f( o.x,  o.y), 0.0).rgb);
  let mx = max(c.r, max(c.g, c.b));
  let mn = min(c.r, min(c.g, c.b));
  let s = (mx - mn) * mx;
  var f = clamp((s - br.threshold + br.knee) / max(2.0 * br.knee, 1e-4), 0.0, 1.0);
  f = f * f;
  return vec4f(c * f, 1.0);
}
)wgsl";

static const char* kBackdropWgsl = R"wgsl(
struct Bd { rect: vec4f, params: vec4f };
@group(1) @binding(0) var<storage, read> bds: array<Bd>;
@group(2) @binding(0) var btex: texture_2d<f32>;
@group(2) @binding(1) var bsmp: sampler;
struct BdOut {
  @builtin(position) pos: vec4f,
  @location(0) local: vec2f,
  @location(1) size: vec2f,
  @location(2) radius: f32,
  @location(3) opacity: f32,
};
@vertex fn vs(@builtin(vertex_index) vi: u32) -> BdOut {
  var corners = array<vec2f, 6>(
    vec2f(0.0, 0.0), vec2f(1.0, 0.0), vec2f(1.0, 1.0),
    vec2f(0.0, 0.0), vec2f(1.0, 1.0), vec2f(0.0, 1.0));
  let c = corners[vi % 6u];
  let b = bds[vi / 6u];
  let px = (b.rect.xy + c * b.rect.zw) * u.scale;
  var o: BdOut;
  o.pos = vec4f(px.x / u.screen.x * 2.0 - 1.0, 1.0 - px.y / u.screen.y * 2.0, 0.0, 1.0);
  o.local = c * b.rect.zw * u.scale;
  o.size = b.rect.zw * u.scale;
  o.radius = b.params.x * u.scale;
  o.opacity = b.params.y;
  return o;
}
@fragment fn fs(in: BdOut) -> @location(0) vec4f {
  let r = min(in.radius, min(in.size.x, in.size.y) * 0.5);
  let q = abs(in.local - in.size * 0.5) - (in.size * 0.5 - vec2f(r));
  let d = length(max(q, vec2f(0.0))) + min(max(q.x, q.y), 0.0) - r;
  let a = clamp(0.5 - d, 0.0, 1.0);
  let col = textureSampleLevel(btex, bsmp, in.pos.xy / u.screen, 0.0).rgb;
  return vec4f(col, a * in.opacity);
}
)wgsl";

static const char* kPostFs = R"wgsl(
struct PostU { grain: f32, vig: f32, cx: f32, cy: f32, rx: f32, ry: f32, start: f32, scale: f32,
               bloom: f32, pad0: f32, pad1: f32, pad2: f32 };
@group(1) @binding(0) var scene: texture_2d<f32>;
@group(1) @binding(1) var<uniform> pu: PostU;
@group(1) @binding(2) var glow: texture_2d<f32>;
@group(1) @binding(3) var gsmp: sampler;
fn hash2(p: vec2f) -> f32 {
  let q = vec2u(vec2i(p) + vec2i(4096));
  var h = q.x * 1664525u + q.y * 1013904223u;
  h ^= h >> 16u; h *= 0x7feb352du; h ^= h >> 15u; h *= 0x846ca68bu; h ^= h >> 16u;
  return f32(h) / 4294967295.0;
}
@fragment fn fs(in: FsOut) -> @location(0) vec4f {
  var c = textureLoad(scene, vec2i(in.pos.xy), 0).rgb;
  if (pu.bloom > 0.0) {
    let g = min(textureSampleLevel(glow, gsmp, in.uv, 0.0).rgb * pu.bloom, vec3f(1.0));
    c = 1.0 - (1.0 - c) * (1.0 - g);
  }
  if (pu.vig > 0.0) {
    let d = (in.pos.xy / u.screen - vec2f(pu.cx, pu.cy)) / vec2f(pu.rx, pu.ry);
    let t = clamp((length(d) - pu.start) / max(1.0 - pu.start, 1e-4), 0.0, 1.0);
    c = c * (1.0 - pu.vig * t);
  }
  if (pu.grain > 0.0) {

    let cp = floor(in.pos.xy / max(pu.scale, 1.0));
    let n = 0.5 + (hash2(cp) - 0.5) * 0.7;
    let lo = 2.0 * c * n;
    let hi = 1.0 - 2.0 * (1.0 - c) * (1.0 - n);
    let ov = select(hi, lo, c < vec3f(0.5));
    c = mix(c, ov, pu.grain);
  }
  return vec4f(c, 1.0);
}
)wgsl";

static WGPUBindGroupLayoutEntry texEntry(uint32_t binding) {
  WGPUBindGroupLayoutEntry e = {};
  e.binding = binding;
  e.visibility = WGPUShaderStage_Fragment;
  e.texture.sampleType = WGPUTextureSampleType_Float;
  e.texture.viewDimension = WGPUTextureViewDimension_2D;
  return e;
}

static WGPUBindGroupLayoutEntry samplerEntry(uint32_t binding) {
  WGPUBindGroupLayoutEntry e = {};
  e.binding = binding;
  e.visibility = WGPUShaderStage_Fragment;
  e.sampler.type = WGPUSamplerBindingType_Filtering;
  return e;
}

static WGPUBindGroupLayout makeLayout(WGPUDevice dev, const WGPUBindGroupLayoutEntry* e,
                                      size_t n) {
  WGPUBindGroupLayoutDescriptor d = {};
  d.entryCount = n;
  d.entries = e;
  return wgpuDeviceCreateBindGroupLayout(dev, &d);
}

void Effects::init(WGPUDevice device, WGPUTextureFormat format,
                   WGPUBindGroupLayout uniformLayout) {
  m_device = device;
  m_format = format;

  WGPUSamplerDescriptor sd = {};
  sd.addressModeU = WGPUAddressMode_ClampToEdge;
  sd.addressModeV = WGPUAddressMode_ClampToEdge;
  sd.addressModeW = WGPUAddressMode_ClampToEdge;
  sd.magFilter = WGPUFilterMode_Linear;
  sd.minFilter = WGPUFilterMode_Linear;
  sd.mipmapFilter = WGPUMipmapFilterMode_Nearest;
  sd.maxAnisotropy = 1;
  m_sampler = wgpuDeviceCreateSampler(device, &sd);

  {
    WGPUBindGroupLayoutEntry u = {};
    u.binding = 2;
    u.visibility = WGPUShaderStage_Fragment;
    u.buffer.type = WGPUBufferBindingType_Uniform;
    u.buffer.hasDynamicOffset = true;
    u.buffer.minBindingSize = sizeof(BlurUniforms);
    WGPUBindGroupLayoutEntry e[3] = {texEntry(0), samplerEntry(1), u};
    m_blurLayout = makeLayout(device, e, 3);
  }
  {
    WGPUBindGroupLayoutEntry s = {};
    s.binding = 0;
    s.visibility = WGPUShaderStage_Vertex;
    s.buffer.type = WGPUBufferBindingType_ReadOnlyStorage;
    m_storageLayout = makeLayout(device, &s, 1);
    WGPUBindGroupLayoutEntry e[2] = {texEntry(0), samplerEntry(1)};
    m_texLayout = makeLayout(device, e, 2);
  }
  {
    WGPUBindGroupLayoutEntry u = {};
    u.binding = 1;
    u.visibility = WGPUShaderStage_Fragment;
    u.buffer.type = WGPUBufferBindingType_Uniform;
    u.buffer.minBindingSize = sizeof(PostUniforms);
    WGPUBindGroupLayoutEntry e[4] = {texEntry(0), u, texEntry(2), samplerEntry(3)};
    m_postLayout = makeLayout(device, e, 4);
  }
  {
    WGPUBindGroupLayoutEntry u = {};
    u.binding = 2;
    u.visibility = WGPUShaderStage_Fragment;
    u.buffer.type = WGPUBufferBindingType_Uniform;
    u.buffer.minBindingSize = sizeof(BrightUniforms);
    WGPUBindGroupLayoutEntry e[3] = {texEntry(0), samplerEntry(1), u};
    m_brightLayout = makeLayout(device, e, 3);
  }

  std::string common = wgsl_common();
  {
    std::string src = common + kFullscreenVs + kBlurFs;
    WGPUBindGroupLayout ls[2] = {uniformLayout, m_blurLayout};
    m_blurPipe = pipeline_vertex_pulled(device, format, src.c_str(), "blur", ls, 2, false);
  }
  {
    std::string src = common + kBackdropWgsl;
    WGPUBindGroupLayout ls[3] = {uniformLayout, m_storageLayout, m_texLayout};
    m_backdropPipe = pipeline_vertex_pulled(device, format, src.c_str(), "backdrop", ls, 3, false);
  }
  {
    std::string src = common + kFullscreenVs + kBrightFs;
    WGPUBindGroupLayout ls[2] = {uniformLayout, m_brightLayout};
    m_brightPipe = pipeline_vertex_pulled(device, format, src.c_str(), "bloom-bright", ls, 2, false);
  }
  {
    std::string src = common + kFullscreenVs + kPostFs;
    WGPUBindGroupLayout ls[2] = {uniformLayout, m_postLayout};
    m_postPipe = pipeline_vertex_pulled(device, format, src.c_str(), "post", ls, 2, false);
  }

  WGPUBufferDescriptor bd = {};
  bd.size = (uint64_t)kSlot * 2 * kMaxBackdrops;
  bd.usage = WGPUBufferUsage_Uniform | WGPUBufferUsage_CopyDst;
  m_blurUniforms = wgpuDeviceCreateBuffer(device, &bd);
  bd.size = sizeof(PostUniforms);
  m_postUniforms = wgpuDeviceCreateBuffer(device, &bd);
  bd.size = (uint64_t)kSlot * 3;
  m_bloomUniforms = wgpuDeviceCreateBuffer(device, &bd);
  bd.size = sizeof(BackdropInstance) * kMaxBackdrops;
  bd.usage = WGPUBufferUsage_Storage | WGPUBufferUsage_CopyDst;
  m_instances = wgpuDeviceCreateBuffer(device, &bd);

  WGPUBindGroupEntry se = {};
  se.binding = 0;
  se.buffer = m_instances;
  se.size = sizeof(BackdropInstance) * kMaxBackdrops;
  WGPUBindGroupDescriptor sg = {};
  sg.layout = m_storageLayout;
  sg.entryCount = 1;
  sg.entries = &se;
  m_storageGroup = wgpuDeviceCreateBindGroup(device, &sg);
}

void Effects::releaseTargets() {
  WGPUBindGroup* groups[] = {&m_blurH, &m_blurV, &m_backdropTex, &m_postGroup,
                             &m_brightGroup, &m_bloomH, &m_bloomV};
  for (auto g : groups) if (*g) { wgpuBindGroupRelease(*g); *g = nullptr; }
  WGPUTextureView* views[] = {&m_sceneView, &m_blurAView, &m_blurBView, &m_bloomAView, &m_bloomBView};
  for (auto v : views) if (*v) { wgpuTextureViewRelease(*v); *v = nullptr; }
  WGPUTexture* texs[] = {&m_scene, &m_blurA, &m_blurB, &m_bloomA, &m_bloomB};
  for (auto t : texs) if (*t) { wgpuTextureDestroy(*t); wgpuTextureRelease(*t); *t = nullptr; }
}

void Effects::resize(int physW, int physH) {
  if (physW == m_w && physH == m_h && m_scene) return;
  if (physW < 1 || physH < 1) return;
  releaseTargets();
  m_w = physW;
  m_h = physH;
  m_hw = std::max(1, (physW + 1) / 2);
  m_hh = std::max(1, (physH + 1) / 2);
  m_qw = std::max(1, (physW + 3) / 4);
  m_qh = std::max(1, (physH + 3) / 4);

  auto make = [&](int w, int h, WGPUTexture& t, WGPUTextureView& v) {
    WGPUTextureDescriptor td = {};
    td.size = {(uint32_t)w, (uint32_t)h, 1};
    td.format = m_format;
    td.usage = WGPUTextureUsage_RenderAttachment | WGPUTextureUsage_TextureBinding;
    td.dimension = WGPUTextureDimension_2D;
    td.mipLevelCount = 1;
    td.sampleCount = 1;
    t = wgpuDeviceCreateTexture(m_device, &td);
    v = wgpuTextureCreateView(t, nullptr);
  };
  make(m_w, m_h, m_scene, m_sceneView);
  make(m_hw, m_hh, m_blurA, m_blurAView);
  make(m_hw, m_hh, m_blurB, m_blurBView);
  make(m_qw, m_qh, m_bloomA, m_bloomAView);
  make(m_qw, m_qh, m_bloomB, m_bloomBView);

  auto texGroup = [&](WGPUBindGroupLayout layout, WGPUTextureView src, WGPUBuffer buf,
                      uint64_t size) {
    WGPUBindGroupEntry e[3] = {};
    e[0].binding = 0;
    e[0].textureView = src;
    e[1].binding = 1;
    e[1].sampler = m_sampler;
    e[2].binding = 2;
    e[2].buffer = buf;
    e[2].size = size;
    WGPUBindGroupDescriptor d = {};
    d.layout = layout;
    d.entryCount = 3;
    d.entries = e;
    return wgpuDeviceCreateBindGroup(m_device, &d);
  };
  m_blurH = texGroup(m_blurLayout, m_sceneView, m_blurUniforms, sizeof(BlurUniforms));
  m_blurV = texGroup(m_blurLayout, m_blurAView, m_blurUniforms, sizeof(BlurUniforms));
  m_brightGroup = texGroup(m_brightLayout, m_sceneView, m_bloomUniforms, sizeof(BrightUniforms));
  m_bloomH = texGroup(m_blurLayout, m_bloomAView, m_bloomUniforms, sizeof(BlurUniforms));
  m_bloomV = texGroup(m_blurLayout, m_bloomBView, m_bloomUniforms, sizeof(BlurUniforms));

  {
    WGPUBindGroupEntry e[2] = {};
    e[0].binding = 0;
    e[0].textureView = m_blurBView;
    e[1].binding = 1;
    e[1].sampler = m_sampler;
    WGPUBindGroupDescriptor d = {};
    d.layout = m_texLayout;
    d.entryCount = 2;
    d.entries = e;
    m_backdropTex = wgpuDeviceCreateBindGroup(m_device, &d);
  }
  {
    WGPUBindGroupEntry e[4] = {};
    e[0].binding = 0;
    e[0].textureView = m_sceneView;
    e[1].binding = 1;
    e[1].buffer = m_postUniforms;
    e[1].size = sizeof(PostUniforms);
    e[2].binding = 2;
    e[2].textureView = m_bloomAView;
    e[3].binding = 3;
    e[3].sampler = m_sampler;
    WGPUBindGroupDescriptor d = {};
    d.layout = m_postLayout;
    d.entryCount = 4;
    d.entries = e;
    m_postGroup = wgpuDeviceCreateBindGroup(m_device, &d);
  }
}

void Effects::upload(WGPUQueue queue, const BackdropInstance* b, uint32_t count, float dpr) {
  m_count = std::min(count, kMaxBackdrops);
  if (m_count == 0) return;
  wgpuQueueWriteBuffer(queue, m_instances, 0, b, sizeof(BackdropInstance) * m_count);
  static unsigned char slots[kSlot * 2 * kMaxBackdrops];
  for (uint32_t i = 0; i < m_count; ++i) {

    float sigma = std::max(0.5f, b[i].params[2] * dpr * 0.5f);
    float radius = std::min(48.0f, std::ceil(sigma * 2.6f));
    for (int pass = 0; pass < 2; ++pass) {
      BlurUniforms u = {};
      u.texel[0] = 1.0f / (float)m_hw;
      u.texel[1] = 1.0f / (float)m_hh;
      u.dir[0] = pass == 0 ? 1.0f : 0.0f;
      u.dir[1] = pass == 0 ? 0.0f : 1.0f;
      u.sigma = sigma;
      u.radius = radius;
      std::memcpy(slots + kSlot * (i * 2 + pass), &u, sizeof(u));
    }
  }
  wgpuQueueWriteBuffer(queue, m_blurUniforms, 0, slots, (size_t)kSlot * 2 * m_count);
}

void Effects::blur(WGPUCommandEncoder enc, WGPUBindGroup uniforms, uint32_t i) const {
  for (int pass = 0; pass < 2; ++pass) {
    WGPURenderPassColorAttachment att = {};
    att.view = pass == 0 ? m_blurAView : m_blurBView;
    att.depthSlice = WGPU_DEPTH_SLICE_UNDEFINED;
    att.loadOp = WGPULoadOp_Clear;
    att.storeOp = WGPUStoreOp_Store;
    att.clearValue = {0, 0, 0, 1};
    WGPURenderPassDescriptor pd = {};
    pd.colorAttachmentCount = 1;
    pd.colorAttachments = &att;
    WGPURenderPassEncoder p = wgpuCommandEncoderBeginRenderPass(enc, &pd);
    wgpuRenderPassEncoderSetPipeline(p, m_blurPipe);
    wgpuRenderPassEncoderSetBindGroup(p, 0, uniforms, 0, nullptr);
    uint32_t off = kSlot * (i * 2 + (uint32_t)pass);
    wgpuRenderPassEncoderSetBindGroup(p, 1, pass == 0 ? m_blurH : m_blurV, 1, &off);
    wgpuRenderPassEncoderDraw(p, 3, 1, 0, 0);
    wgpuRenderPassEncoderEnd(p);
    wgpuRenderPassEncoderRelease(p);
  }
}

void Effects::draw(WGPURenderPassEncoder pass, uint32_t i) const {
  wgpuRenderPassEncoderSetPipeline(pass, m_backdropPipe);
  wgpuRenderPassEncoderSetBindGroup(pass, 1, m_storageGroup, 0, nullptr);
  wgpuRenderPassEncoderSetBindGroup(pass, 2, m_backdropTex, 0, nullptr);
  wgpuRenderPassEncoderDraw(pass, 6, 1, 6 * i, 0);
}

void Effects::pass(WGPUCommandEncoder enc, WGPUTextureView dst, WGPURenderPipeline pipe,
                   WGPUBindGroup uniforms, WGPUBindGroup group, const uint32_t* offset) const {
  WGPURenderPassColorAttachment att = {};
  att.view = dst;
  att.depthSlice = WGPU_DEPTH_SLICE_UNDEFINED;
  att.loadOp = WGPULoadOp_Clear;
  att.storeOp = WGPUStoreOp_Store;
  att.clearValue = {0, 0, 0, 1};
  WGPURenderPassDescriptor pd = {};
  pd.colorAttachmentCount = 1;
  pd.colorAttachments = &att;
  WGPURenderPassEncoder p = wgpuCommandEncoderBeginRenderPass(enc, &pd);
  wgpuRenderPassEncoderSetPipeline(p, pipe);
  wgpuRenderPassEncoderSetBindGroup(p, 0, uniforms, 0, nullptr);
  wgpuRenderPassEncoderSetBindGroup(p, 1, group, offset ? 1 : 0, offset);
  wgpuRenderPassEncoderDraw(p, 3, 1, 0, 0);
  wgpuRenderPassEncoderEnd(p);
  wgpuRenderPassEncoderRelease(p);
}

void Effects::post(WGPUCommandEncoder enc, WGPUTextureView target, WGPUBindGroup uniforms,
                   WGPUQueue queue, const PostFx& fx, float dpr) {
  const bool bloom = fx.bloom > 0.0f;
  if (bloom) {

    static unsigned char slots[kSlot * 3];
    BrightUniforms b = {};
    b.texel[0] = 1.0f / (float)m_w;
    b.texel[1] = 1.0f / (float)m_h;
    b.threshold = fx.bloomThreshold;
    b.knee = fx.bloomKnee;
    std::memcpy(slots, &b, sizeof(b));
    float sigma = std::max(0.5f, fx.bloomRadius * dpr * 0.25f);
    float radius = std::min(48.0f, std::ceil(sigma * 2.6f));
    for (int i = 0; i < 2; ++i) {
      BlurUniforms u = {};
      u.texel[0] = 1.0f / (float)m_qw;
      u.texel[1] = 1.0f / (float)m_qh;
      u.dir[0] = i == 0 ? 1.0f : 0.0f;
      u.dir[1] = i == 0 ? 0.0f : 1.0f;
      u.sigma = sigma;
      u.radius = radius;
      std::memcpy(slots + kSlot * (1 + i), &u, sizeof(u));
    }
    wgpuQueueWriteBuffer(queue, m_bloomUniforms, 0, slots, sizeof(slots));
    pass(enc, m_bloomAView, m_brightPipe, uniforms, m_brightGroup, nullptr);
    uint32_t h = kSlot, v = kSlot * 2;
    pass(enc, m_bloomBView, m_blurPipe, uniforms, m_bloomH, &h);
    pass(enc, m_bloomAView, m_blurPipe, uniforms, m_bloomV, &v);
  }
  PostUniforms u = {fx.grain, fx.vignette, fx.vigCx, fx.vigCy,
                    fx.vigRx, fx.vigRy, fx.vigStart, dpr,
                    bloom ? fx.bloom : 0.0f, 0, 0, 0};
  wgpuQueueWriteBuffer(queue, m_postUniforms, 0, &u, sizeof(u));
  pass(enc, target, m_postPipe, uniforms, m_postGroup, nullptr);
}
