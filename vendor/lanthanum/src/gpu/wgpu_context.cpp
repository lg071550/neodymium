#include "wgpu_context.h"

#include <cctype>
#include <cstdio>
#include <cstring>

static WGPUAdapterInfo g_adapterInfo = {};
static char g_aiVendor[128] = {};
static char g_aiArchitecture[128] = {};
static char g_aiDevice[128] = {};
static char g_aiDescription[256] = {};

static void copy_adapter_string(WGPUStringView sv, char* dst, size_t cap) {
  size_t n = 0;
  if (sv.data) {
    n = sv.length == WGPU_STRLEN ? strlen(sv.data) : sv.length;
    if (n > cap - 1) n = cap - 1;
    memcpy(dst, sv.data, n);
  }
  dst[n] = '\0';
}

static void capture_adapter_info(WGPUAdapter adapter) {
  WGPUAdapterInfo info = {};
  wgpuAdapterGetInfo(adapter, &info);
  copy_adapter_string(info.vendor, g_aiVendor, sizeof g_aiVendor);
  copy_adapter_string(info.architecture, g_aiArchitecture, sizeof g_aiArchitecture);
  copy_adapter_string(info.device, g_aiDevice, sizeof g_aiDevice);
  copy_adapter_string(info.description, g_aiDescription, sizeof g_aiDescription);
  wgpuAdapterInfoFreeMembers(info);

  g_adapterInfo.vendor = WGPUStringView{g_aiVendor, WGPU_STRLEN};
  g_adapterInfo.architecture = WGPUStringView{g_aiArchitecture, WGPU_STRLEN};
  g_adapterInfo.device = WGPUStringView{g_aiDevice, WGPU_STRLEN};
  g_adapterInfo.description = WGPUStringView{g_aiDescription, WGPU_STRLEN};
}

const WGPUAdapterInfo& gpu_adapter_info() { return g_adapterInfo; }

static bool contains_ci(const char* hay, const char* needle) {
  if (!hay) return false;
  size_t nl = strlen(needle);
  for (const char* p = hay; *p; ++p) {
    size_t i = 0;
    while (i < nl && p[i] &&
           tolower((unsigned char)p[i]) == tolower((unsigned char)needle[i]))
      ++i;
    if (i == nl) return true;
  }
  return false;
}

bool gpu_adapter_is_software() {

  const char* fields[4] = {g_aiVendor, g_aiArchitecture, g_aiDevice, g_aiDescription};
  for (const char* f : fields) {
    if (contains_ci(f, "swiftshader") || contains_ci(f, "software") ||
        contains_ci(f, "llvmpipe") || contains_ci(f, "lavapipe"))
      return true;
  }
  return contains_ci(g_aiVendor, "google") && !g_aiArchitecture[0] && !g_aiDevice[0] &&
         !g_aiDescription[0];
}

static GpuErrorFn g_errorFn = nullptr;

void gpu_set_error_handler(GpuErrorFn fn) { g_errorFn = fn; }

void gpu_report_error(const char* msg) {
  fprintf(stderr, "lanthanum: %s\n", msg);
  if (g_errorFn) g_errorFn(msg);
}

static WGPUTextureFormat srgb_view_format(WGPUTextureFormat f) {
  switch (f) {
    case WGPUTextureFormat_BGRA8Unorm: return WGPUTextureFormat_BGRA8UnormSrgb;
    case WGPUTextureFormat_RGBA8Unorm: return WGPUTextureFormat_RGBA8UnormSrgb;
    default: return f;
  }
}

static void on_error(WGPUDevice const*, WGPUErrorType type, WGPUStringView message,
                     void*, void*) {
  char buf[256];
  int len = message.length < 200 ? (int)message.length : 200;
  snprintf(buf, sizeof buf, "WebGPU uncaptured error (type %d): %.*s",
           (int)type, len, message.data ? message.data : "");
  gpu_report_error(buf);
}

static void on_device_lost(WGPUDevice const*, WGPUDeviceLostReason reason,
                           WGPUStringView message, void* ud1, void*) {
  if (reason == WGPUDeviceLostReason_Destroyed) return;
  if (ud1) {
    GpuContext& g = *static_cast<GpuContext*>(ud1);
    g.failed = true;
    g.ready = false;
  }
  char buf[256];
  int len = message.length < 200 ? (int)message.length : 200;
  snprintf(buf, sizeof buf, "WebGPU device lost (reason %d): %.*s",
           (int)reason, len, message.data ? message.data : "");
  gpu_report_error(buf);
}

static void on_device(WGPURequestDeviceStatus status, WGPUDevice device,
                      WGPUStringView message, void* ud1, void* ud2) {
  GpuContext& g = *static_cast<GpuContext*>(ud1);
  if (status != WGPURequestDeviceStatus_Success) {
    fprintf(stderr, "lanthanum: webgpu: device request failed: %.*s\n",
            (int)message.length, message.data ? message.data : "");
    g.failed = true;
    gpu_report_error("WebGPU device request failed");
    return;
  }
  g.device = device;
}

static void on_adapter(WGPURequestAdapterStatus status, WGPUAdapter adapter,
                       WGPUStringView message, void* ud1, void* ud2) {
  GpuContext& g = *static_cast<GpuContext*>(ud1);
  if (status != WGPURequestAdapterStatus_Success) {
    fprintf(stderr, "lanthanum: webgpu: adapter request failed: %.*s\n",
            (int)message.length, message.data ? message.data : "");
    g.failed = true;
    gpu_report_error("WebGPU is not available in this browser");
    return;
  }
  g.adapter = adapter;
  capture_adapter_info(adapter);

  WGPUDeviceDescriptor desc = {};
  desc.deviceLostCallbackInfo.mode = WGPUCallbackMode_AllowProcessEvents;
  desc.deviceLostCallbackInfo.callback = on_device_lost;
  desc.deviceLostCallbackInfo.userdata1 = &g;
  desc.uncapturedErrorCallbackInfo.callback = on_error;
  WGPURequestDeviceCallbackInfo cb = {};
  cb.mode = WGPUCallbackMode_AllowProcessEvents;
  cb.callback = on_device;
  cb.userdata1 = &g;
  wgpuAdapterRequestDevice(g.adapter, &desc, cb);
}

void gpu_begin_init(GpuContext& g, const char* canvasSelector) {
  g.instance = wgpuCreateInstance(nullptr);

  WGPUEmscriptenSurfaceSourceCanvasHTMLSelector canvasDesc = {};
  canvasDesc.chain.sType = WGPUSType_EmscriptenSurfaceSourceCanvasHTMLSelector;
  canvasDesc.selector.data = canvasSelector;
  canvasDesc.selector.length = WGPU_STRLEN;

  WGPUSurfaceDescriptor sd = {};
  sd.nextInChain = &canvasDesc.chain;
  g.surface = wgpuInstanceCreateSurface(g.instance, &sd);

  WGPURequestAdapterOptions opts = {};
  opts.compatibleSurface = g.surface;
  opts.powerPreference = WGPUPowerPreference_HighPerformance;

  WGPURequestAdapterCallbackInfo cb = {};
  cb.mode = WGPUCallbackMode_AllowProcessEvents;
  cb.callback = on_adapter;
  cb.userdata1 = &g;
  wgpuInstanceRequestAdapter(g.instance, &opts, cb);
}

bool gpu_poll(GpuContext& g) {
  if (g.ready) return true;
  if (!g.instance || g.failed) return false;
  wgpuInstanceProcessEvents(g.instance);
  if (!g.device || !g.adapter) return false;

  g.queue = wgpuDeviceGetQueue(g.device);

  WGPUSurfaceCapabilities caps = {};
  wgpuSurfaceGetCapabilities(g.surface, g.adapter, &caps);

  g.surfaceFormat = WGPUTextureFormat_BGRA8Unorm;
  if (!g.linearBlendView) {
    for (size_t i = 0; i < caps.formatCount; ++i) {
      if (caps.formats[i] == WGPUTextureFormat_BGRA8UnormSrgb ||
          caps.formats[i] == WGPUTextureFormat_RGBA8UnormSrgb) {
        g.surfaceFormat = caps.formats[i];
        break;
      }
    }
  }
  if (caps.formatCount > 0 && g.surfaceFormat == WGPUTextureFormat_BGRA8Unorm) {

    g.surfaceFormat = caps.formats[0];
  }
  g.presentMode = WGPUPresentMode_Fifo;
  bool hasMailbox = false;
  for (size_t i = 0; i < caps.presentModeCount; ++i) {
    if (caps.presentModes[i] == WGPUPresentMode_Immediate) {
      g.presentMode = WGPUPresentMode_Immediate;
      break;
    }
    if (caps.presentModes[i] == WGPUPresentMode_Mailbox) hasMailbox = true;
  }
  if (g.presentMode == WGPUPresentMode_Fifo && hasMailbox)
    g.presentMode = WGPUPresentMode_Mailbox;
  wgpuSurfaceCapabilitiesFreeMembers(caps);
  g.renderFormat = g.linearBlendView ? g.surfaceFormat
                                     : srgb_view_format(g.surfaceFormat);

  g.ready = true;
  return true;
}

void gpu_resize(GpuContext& g, int physW, int physH) {
  if (physW == g.width && physH == g.height) return;
  if (physW < 1 || physH < 1) return;
  g.width = physW;
  g.height = physH;

  WGPUSurfaceConfiguration cfg = {};
  cfg.device = g.device;
  cfg.format = g.surfaceFormat;
  cfg.usage = WGPUTextureUsage_RenderAttachment;
  cfg.width = (uint32_t)physW;
  cfg.height = (uint32_t)physH;
  cfg.presentMode = g.presentMode;
  cfg.alphaMode = WGPUCompositeAlphaMode_Auto;

  if (g.renderFormat != g.surfaceFormat) {
    cfg.viewFormatCount = 1;
    cfg.viewFormats = &g.renderFormat;
  }
  wgpuSurfaceConfigure(g.surface, &cfg);
}

WGPUTextureView gpu_next_frame(GpuContext& g, WGPUTexture* outTexture) {
  *outTexture = nullptr;

  WGPUSurfaceTexture st = {};
  wgpuSurfaceGetCurrentTexture(g.surface, &st);
  if (st.status != WGPUSurfaceGetCurrentTextureStatus_SuccessOptimal &&
      st.status != WGPUSurfaceGetCurrentTextureStatus_SuccessSuboptimal) {

    if (st.status == WGPUSurfaceGetCurrentTextureStatus_Outdated ||
        st.status == WGPUSurfaceGetCurrentTextureStatus_Lost) {
      int w = g.width, h = g.height;
      g.width = 0;
      gpu_resize(g, w, h);
    }
    return nullptr;
  }

  *outTexture = st.texture;
  if (g.renderFormat != g.surfaceFormat) {

    WGPUTextureViewDescriptor viewDesc = {};
    viewDesc.format = g.renderFormat;
    viewDesc.dimension = WGPUTextureViewDimension_2D;
    viewDesc.baseMipLevel = 0;
    viewDesc.mipLevelCount = 1;
    viewDesc.baseArrayLayer = 0;
    viewDesc.arrayLayerCount = 1;
    viewDesc.aspect = WGPUTextureAspect_All;
    return wgpuTextureCreateView(st.texture, &viewDesc);
  }
  return wgpuTextureCreateView(st.texture, nullptr);
}

void gpu_present(GpuContext&) {}
