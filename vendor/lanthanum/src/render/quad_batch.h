#pragma once

#include <webgpu/webgpu.h>
#include <cstdint>

struct QuadInstance {
  float rect[4];
  float color[4];
  float params[4];

  float color2[4];

  float params2[4];

};

struct QuadBatch {
  WGPUDevice device = nullptr;
  WGPURenderPipeline pipeline = nullptr;
  WGPUBuffer instances = nullptr;
  WGPUBindGroupLayout storageLayout = nullptr;
  WGPUBindGroup storageGroup = nullptr;
  uint32_t capacity = 0;

  void init(WGPUDevice device, WGPUTextureFormat format, WGPUBindGroupLayout uniformLayout,
            bool blendInSrgb = false);
  void upload(WGPUQueue queue, const QuadInstance* data, uint32_t count);

  void draw(WGPURenderPassEncoder pass, uint32_t first, uint32_t count,
            WGPURenderPipeline& lastPipe) const;
};
