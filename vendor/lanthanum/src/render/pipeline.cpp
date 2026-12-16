#include "pipeline.h"

#include <cctype>
#include <string>

const char* wgsl_common() {
  return R"wgsl(
struct Uniforms { screen: vec2f, scale: f32, pad: f32 };
@group(0) @binding(0) var<uniform> u: Uniforms;

fn srgb_to_linear(c: f32) -> f32 {
  return select(c / 12.92, pow((c + 0.055) / 1.055, 2.4), c >= 0.04045);
}
)wgsl";
}

WGPUShaderModule pipeline_shader(WGPUDevice device, const char* wgsl, const char* label) {
  WGPUShaderSourceWGSL src = {};
  src.chain.sType = WGPUSType_ShaderSourceWGSL;
  src.code.data = wgsl;
  src.code.length = WGPU_STRLEN;

  WGPUShaderModuleDescriptor desc = {};
  desc.label.data = label;
  desc.label.length = WGPU_STRLEN;
  desc.nextInChain = &src.chain;
  return wgpuDeviceCreateShaderModule(device, &desc);
}

WGPUBindGroupLayout pipeline_uniform_layout(WGPUDevice device) {
  WGPUBindGroupLayoutEntry entry = {};
  entry.binding = 0;
  entry.visibility = (WGPUShaderStage)(WGPUShaderStage_Vertex | WGPUShaderStage_Fragment);
  entry.buffer.type = WGPUBufferBindingType_Uniform;
  entry.buffer.minBindingSize = sizeof(FrameUniforms);

  WGPUBindGroupLayoutDescriptor desc = {};
  desc.entryCount = 1;
  desc.entries = &entry;
  return wgpuDeviceCreateBindGroupLayout(device, &desc);
}

WGPUBuffer pipeline_uniform_buffer(WGPUDevice device) {
  WGPUBufferDescriptor desc = {};
  desc.size = sizeof(FrameUniforms);
  desc.usage = WGPUBufferUsage_Uniform | WGPUBufferUsage_CopyDst;
  return wgpuDeviceCreateBuffer(device, &desc);
}

WGPUBindGroup pipeline_uniform_group(WGPUDevice device, WGPUBindGroupLayout layout,
                                     WGPUBuffer buf) {
  WGPUBindGroupEntry entry = {};
  entry.binding = 0;
  entry.buffer = buf;
  entry.size = sizeof(FrameUniforms);

  WGPUBindGroupDescriptor desc = {};
  desc.layout = layout;
  desc.entryCount = 1;
  desc.entries = &entry;
  return wgpuDeviceCreateBindGroup(device, &desc);
}

WGPUBlendState pipeline_blend_state() {
  WGPUBlendState blend = {};
  blend.color.srcFactor = WGPUBlendFactor_SrcAlpha;
  blend.color.dstFactor = WGPUBlendFactor_OneMinusSrcAlpha;
  blend.color.operation = WGPUBlendOperation_Add;
  blend.alpha.srcFactor = WGPUBlendFactor_One;
  blend.alpha.dstFactor = WGPUBlendFactor_OneMinusSrcAlpha;
  blend.alpha.operation = WGPUBlendOperation_Add;
  return blend;
}

static const char* kWgslSrgbEncode = R"wgsl(
fn linear_to_srgb(c: f32) -> f32 {
  return select(c * 12.92, pow(c, 1.0 / 2.4) * 1.055 - 0.055, c >= 0.0031308);
}

fn encode_output(c: vec4f) -> vec4f {
  return vec4f(linear_to_srgb(c.r), linear_to_srgb(c.g), linear_to_srgb(c.b), c.a);
}
)wgsl";

static bool isIdentChar(char c) {
  return std::isalnum(static_cast<unsigned char>(c)) || c == '_';
}

static std::string srgb_encode_fragment_output(const char* wgsl) {
  std::string src = wgsl;
  static const char kEntry[] = "@fragment fn fs(";
  const size_t entry = src.find(kEntry);
  if (entry == std::string::npos) return src;
  const size_t brace = src.find('{', entry);
  if (brace == std::string::npos) return src;

  int depth = 0;
  size_t end = std::string::npos;
  for (size_t i = brace; i < src.size(); ++i) {
    if (src[i] == '{') {
      ++depth;
    } else if (src[i] == '}' && --depth == 0) {
      end = i;
      break;
    }
  }
  if (end == std::string::npos) return src;

  const size_t ret = src.rfind("return", end);
  if (ret == std::string::npos || ret < brace) return src;
  if (ret > brace && isIdentChar(src[ret - 1])) return src;
  const size_t semi = src.find(';', ret);
  if (semi == std::string::npos || semi > end) return src;

  src.insert(semi, 1, ')');

  const size_t kw = (ret + 6 < src.size() && std::isspace(static_cast<unsigned char>(src[ret + 6]))) ? 7 : 6;
  src.replace(ret, kw, "return encode_output(");
  src += kWgslSrgbEncode;
  return src;
}

static WGPURenderPipeline make_pipeline(WGPUDevice device, WGPUTextureFormat format,
                                        const char* wgsl, const char* label,
                                        const WGPUBindGroupLayout* layouts,
                                        uint32_t layoutCount,
                                        const WGPUVertexBufferLayout* vertexBuffers,
                                        uint32_t bufferCount, bool blend_in_srgb) {

  std::string encoded;
  const char* effectiveWgsl = wgsl;
  if (blend_in_srgb) {
    encoded = srgb_encode_fragment_output(wgsl);
    effectiveWgsl = encoded.c_str();
  }
  WGPUShaderModule shader = pipeline_shader(device, effectiveWgsl, label);

  WGPUBlendState blend = pipeline_blend_state();
  WGPUColorTargetState colorTarget = {};
  colorTarget.format = format;
  colorTarget.blend = &blend;
  colorTarget.writeMask = WGPUColorWriteMask_All;

  WGPUFragmentState fragment = {};
  fragment.module = shader;
  fragment.entryPoint.data = "fs";
  fragment.entryPoint.length = WGPU_STRLEN;
  fragment.targetCount = 1;
  fragment.targets = &colorTarget;

  WGPUPipelineLayoutDescriptor plDesc = {};
  plDesc.bindGroupLayoutCount = layoutCount;
  plDesc.bindGroupLayouts = layouts;
  WGPUPipelineLayout plLayout = wgpuDeviceCreatePipelineLayout(device, &plDesc);

  WGPURenderPipelineDescriptor desc = {};
  desc.layout = plLayout;
  desc.vertex.module = shader;
  desc.vertex.entryPoint.data = "vs";
  desc.vertex.entryPoint.length = WGPU_STRLEN;
  desc.vertex.bufferCount = bufferCount;
  desc.vertex.buffers = vertexBuffers;
  desc.fragment = &fragment;
  desc.primitive.topology = WGPUPrimitiveTopology_TriangleList;
  desc.primitive.stripIndexFormat = WGPUIndexFormat_Undefined;
  desc.primitive.frontFace = WGPUFrontFace_CCW;
  desc.primitive.cullMode = WGPUCullMode_None;
  desc.multisample.count = 1;
  desc.multisample.mask = 0xFFFFFFFF;
  desc.multisample.alphaToCoverageEnabled = false;

  WGPURenderPipeline pipeline = wgpuDeviceCreateRenderPipeline(device, &desc);

  wgpuPipelineLayoutRelease(plLayout);
  wgpuShaderModuleRelease(shader);
  return pipeline;
}

WGPURenderPipeline pipeline_instanced(WGPUDevice device, WGPUTextureFormat format,
                                      const char* wgsl, const char* label,
                                      uint64_t instanceStride,
                                      const WGPUBindGroupLayout* layouts,
                                      uint32_t layoutCount,
                                      uint32_t attributeCount,
                                      bool blend_in_srgb) {
  WGPUVertexAttribute attrs[4] = {};
  for (uint32_t i = 0; i < attributeCount && i < 4; ++i) {
    attrs[i].format = WGPUVertexFormat_Float32x4;
    attrs[i].offset = 16 * i;
    attrs[i].shaderLocation = i;
  }

  WGPUVertexBufferLayout vb = {};
  vb.arrayStride = instanceStride;
  vb.stepMode = WGPUVertexStepMode_Instance;
  vb.attributeCount = attributeCount;
  vb.attributes = attrs;

  return make_pipeline(device, format, wgsl, label, layouts, layoutCount, &vb, 1,
                       blend_in_srgb);
}

WGPURenderPipeline pipeline_vertex_pulled(WGPUDevice device, WGPUTextureFormat format,
                                          const char* wgsl, const char* label,
                                          const WGPUBindGroupLayout* layouts,
                                          uint32_t layoutCount,
                                          bool blend_in_srgb) {
  return make_pipeline(device, format, wgsl, label, layouts, layoutCount, nullptr, 0,
                       blend_in_srgb);
}
