#pragma once

#include <webgpu/webgpu.h>

struct FrameUniforms {
  float screenW, screenH;
  float scale;
  float pad;

};

WGPUShaderModule pipeline_shader(WGPUDevice device, const char* wgsl, const char* label);

const char* wgsl_common();

WGPUBindGroupLayout pipeline_uniform_layout(WGPUDevice device);
WGPUBuffer pipeline_uniform_buffer(WGPUDevice device);
WGPUBindGroup pipeline_uniform_group(WGPUDevice device, WGPUBindGroupLayout layout,
                                     WGPUBuffer buf);

WGPUBlendState pipeline_blend_state();

WGPURenderPipeline pipeline_instanced(WGPUDevice device, WGPUTextureFormat format,
                                      const char* wgsl, const char* label,
                                      uint64_t instanceStride,
                                      const WGPUBindGroupLayout* layouts,
                                      uint32_t layoutCount,
                                      uint32_t attributeCount = 3,
                                      bool blend_in_srgb = false);

WGPURenderPipeline pipeline_vertex_pulled(WGPUDevice device, WGPUTextureFormat format,
                                          const char* wgsl, const char* label,
                                          const WGPUBindGroupLayout* layouts,
                                          uint32_t layoutCount,
                                          bool blend_in_srgb = false);
