#pragma once

#include <webgpu/webgpu.h>

struct GpuContext {
  WGPUInstance instance = nullptr;
  WGPUSurface surface = nullptr;
  WGPUAdapter adapter = nullptr;
  WGPUDevice device = nullptr;
  WGPUQueue queue = nullptr;
  WGPUTextureFormat surfaceFormat = WGPUTextureFormat_Undefined;

  WGPUPresentMode presentMode = WGPUPresentMode_Fifo;

  WGPUTextureFormat renderFormat = WGPUTextureFormat_Undefined;
  int width = 0, height = 0;
  bool ready = false;
  bool failed = false;

  bool linearBlendView = false;
};

const WGPUAdapterInfo& gpu_adapter_info();

bool gpu_adapter_is_software();

void gpu_begin_init(GpuContext& g, const char* canvasSelector);

using GpuErrorFn = void (*)(const char* msg);
void gpu_set_error_handler(GpuErrorFn fn);

void gpu_report_error(const char* msg);

bool gpu_poll(GpuContext& g);

void gpu_resize(GpuContext& g, int physW, int physH);

WGPUTextureView gpu_next_frame(GpuContext& g, WGPUTexture* outTexture);

void gpu_present(GpuContext& g);
