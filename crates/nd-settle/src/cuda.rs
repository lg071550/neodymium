use std::ffi::{c_char, c_int, c_uint, c_void};
use std::marker::PhantomData;
use std::sync::{Mutex, OnceLock};

use ark_bn254::{Fq, Fq2, Fr, G1Affine, G1Projective, G2Affine, G2Projective};
use ark_ec::AffineRepr;
use ark_ff::{AdditiveGroup, BigInt, FftField, Field, One, PrimeField, Zero};
use ark_poly::{EvaluationDomain, GeneralEvaluationDomain};

use crate::prove::{CompactQuery, CsrMatrix};

const CUBIN_BYTES: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/bn254_groth16.cubin"));

const _: () = assert!(core::mem::size_of::<Fr>() == 32 && core::mem::align_of::<Fr>() == 8);
const _: () = assert!(core::mem::size_of::<Fq>() == 32 && core::mem::align_of::<Fq>() == 8);

const MSM_W: usize = 13;
const MSM_WINS: usize = 255usize.div_ceil(MSM_W);
const MSM_BUCKETS: usize = MSM_WINS << (MSM_W - 1);
const MSM_SCAN_BLOCKS: u32 = (MSM_BUCKETS / 256) as u32;
const MAX_LARGE_BUCKETS: usize = 512;
const SPLIT_BLOCKS: u32 = 16;
const WIN_CHUNKS: usize = 256;
const _: () = assert!(MSM_BUCKETS == MSM_WINS * WIN_CHUNKS * 16);

type CuResult = c_int;
type CuDevice = c_int;
type CuContext = *mut c_void;
type CuModule = *mut c_void;
type CuFunction = *mut c_void;
type CuDevicePtr = u64;

type FnCuInit = unsafe extern "system" fn(c_uint) -> CuResult;
type FnCuDeviceGet = unsafe extern "system" fn(*mut CuDevice, c_int) -> CuResult;
type FnCuDevicePrimaryCtxRetain = unsafe extern "system" fn(*mut CuContext, CuDevice) -> CuResult;
type FnCuCtxSetCurrent = unsafe extern "system" fn(CuContext) -> CuResult;
type FnCuModuleLoadData = unsafe extern "system" fn(*mut CuModule, *const c_void) -> CuResult;
type FnCuModuleGetFunction = unsafe extern "system" fn(*mut CuFunction, CuModule, *const c_char) -> CuResult;
type FnCuMemAlloc = unsafe extern "system" fn(*mut CuDevicePtr, usize) -> CuResult;
type FnCuMemFree = unsafe extern "system" fn(CuDevicePtr) -> CuResult;
type FnCuMemHostAlloc = unsafe extern "system" fn(*mut *mut c_void, usize, c_uint) -> CuResult;
type FnCuMemFreeHost = unsafe extern "system" fn(*mut c_void) -> CuResult;
type FnCuMemcpyHtoD = unsafe extern "system" fn(CuDevicePtr, *const c_void, usize) -> CuResult;
type FnCuMemcpyDtoH = unsafe extern "system" fn(*mut c_void, CuDevicePtr, usize) -> CuResult;
type FnCuLaunchKernel = unsafe extern "system" fn(
    CuFunction,
    c_uint,
    c_uint,
    c_uint,
    c_uint,
    c_uint,
    c_uint,
    c_uint,
    *mut c_void,
    *mut *mut c_void,
    *mut *mut c_void,
) -> CuResult;
type FnCuCtxSynchronize = unsafe extern "system" fn() -> CuResult;

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryA(name: *const c_char) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
}

#[cfg(unix)]
unsafe extern "C" {
    fn dlopen(filename: *const c_char, flag: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

#[cfg(windows)]
unsafe fn open_cuda_lib() -> *mut c_void {
    unsafe { LoadLibraryA(c"nvcuda.dll".as_ptr()) }
}

#[cfg(unix)]
unsafe fn open_cuda_lib() -> *mut c_void {
    const RTLD_LAZY: c_int = 1;
    unsafe {
        let p = dlopen(c"libcuda.so.1".as_ptr(), RTLD_LAZY);
        if !p.is_null() {
            p
        } else {
            dlopen(c"libcuda.so".as_ptr(), RTLD_LAZY)
        }
    }
}

#[cfg(any(windows, unix))]
unsafe fn load_sym<T>(lib: *mut c_void, name: &[u8]) -> Option<T> {
    #[cfg(windows)]
    let p = unsafe { GetProcAddress(lib, name.as_ptr() as *const c_char) };
    #[cfg(unix)]
    let p = unsafe { dlsym(lib, name.as_ptr() as *const c_char) };
    if p.is_null() {
        None
    } else {
        Some(unsafe { core::mem::transmute_copy(&p) })
    }
}

struct CudaApi {
    ctx: CuContext,
    f_zero_u32: CuFunction,
    f_fr_from_mont: CuFunction,
    f_spmv_csr_fr: CuFunction,
    f_ntt_dif: CuFunction,
    f_ntt_dit: CuFunction,
    f_ntt_dif_pair: CuFunction,
    f_ntt_dit_pair: CuFunction,
    f_ntt_dif_256: CuFunction,
    f_ntt_dif_scale_dit_256: CuFunction,
    f_fr_vec_mul: CuFunction,
    f_qap_combine: CuFunction,
    f_bitrev_unmont: CuFunction,
    f_msm_count: CuFunction,
    f_msm_scan_blocks: CuFunction,
    f_msm_scan_sums: CuFunction,
    f_msm_add_offs: CuFunction,
    f_msm_scatter: CuFunction,
    f_msm_accum_g1: CuFunction,
    f_msm_large_part_g1: CuFunction,
    f_msm_large_finish_g1: CuFunction,
    f_msm_chunks_g1: CuFunction,
    f_msm_wins_g1: CuFunction,
    f_msm_accum_g2: CuFunction,
    f_msm_large_part_g2: CuFunction,
    f_msm_large_finish_g2: CuFunction,
    f_msm_chunks_g2: CuFunction,
    f_msm_wins_g2: CuFunction,
    cu_ctx_set_current: FnCuCtxSetCurrent,
    cu_mem_alloc: FnCuMemAlloc,
    cu_mem_free: FnCuMemFree,
    cu_mem_host_alloc: FnCuMemHostAlloc,
    cu_mem_free_host: FnCuMemFreeHost,
    cu_memcpy_htod: FnCuMemcpyHtoD,
    cu_memcpy_dtoh: FnCuMemcpyDtoH,
    cu_launch_kernel: FnCuLaunchKernel,
    cu_ctx_synchronize: FnCuCtxSynchronize,
}

unsafe impl Send for CudaApi {}
unsafe impl Sync for CudaApi {}

impl CudaApi {
    unsafe fn alloc_upload<T>(&self, slice: &[T]) -> Option<CuDevicePtr> {
        let bytes = core::mem::size_of_val(slice).max(4);
        let mut ptr = 0u64;
        if unsafe { (self.cu_mem_alloc)(&mut ptr, bytes) } != 0 {
            return None;
        }
        if !slice.is_empty()
            && unsafe { (self.cu_memcpy_htod)(ptr, slice.as_ptr() as *const c_void, core::mem::size_of_val(slice)) }
                != 0
        {
            unsafe { (self.cu_mem_free)(ptr) };
            return None;
        }
        Some(ptr)
    }

    unsafe fn free_ptr(&self, ptr: CuDevicePtr) {
        if ptr != 0 {
            unsafe { (self.cu_mem_free)(ptr) };
        }
    }

    unsafe fn launch(&self, func: CuFunction, grid_x: u32, block_x: u32, args: &mut [*mut c_void]) -> bool {
        unsafe { self.launch2d(func, grid_x, 1, block_x, args) }
    }

    unsafe fn launch2d(
        &self,
        func: CuFunction,
        grid_x: u32,
        grid_y: u32,
        block_x: u32,
        args: &mut [*mut c_void],
    ) -> bool {
        unsafe {
            (self.cu_launch_kernel)(
                func,
                grid_x,
                grid_y,
                1,
                block_x,
                1,
                1,
                0,
                core::ptr::null_mut(),
                args.as_mut_ptr(),
                core::ptr::null_mut(),
            ) == 0
        }
    }
}

struct GpuWorkspace {
    api: &'static CudaApi,
    d_z: CuDevicePtr,
    d_z_std: CuDevicePtr,
    z_cap: usize,
    d_a: CuDevicePtr,
    d_b: CuDevicePtr,
    d_c: CuDevicePtr,
    d_h_std: CuDevicePtr,
    dom_cap: usize,
    d_entries: CuDevicePtr,
    entries_cap: usize,

    d_counts: CuDevicePtr,
    d_offsets: CuDevicePtr,
    d_cursors: CuDevicePtr,
    d_block_sums: CuDevicePtr,
    d_block_offsets: CuDevicePtr,
    d_large_buckets: CuDevicePtr,
    d_large_partials: CuDevicePtr,
    d_num_large: CuDevicePtr,
    d_buckets: CuDevicePtr,
    d_partials_tri: CuDevicePtr,
    d_partials_run: CuDevicePtr,
    d_win_sums: CuDevicePtr,
    pinned_z: *mut c_void,
    pinned_cap: usize,
}

unsafe impl Send for GpuWorkspace {}

impl Drop for GpuWorkspace {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.api.cu_ctx_set_current)(self.api.ctx);
            for ptr in [
                self.d_z,
                self.d_z_std,
                self.d_a,
                self.d_b,
                self.d_c,
                self.d_h_std,
                self.d_entries,
                self.d_counts,
                self.d_offsets,
                self.d_cursors,
                self.d_block_sums,
                self.d_block_offsets,
                self.d_large_buckets,
                self.d_large_partials,
                self.d_num_large,
                self.d_buckets,
                self.d_partials_tri,
                self.d_partials_run,
                self.d_win_sums,
            ] {
                self.api.free_ptr(ptr);
            }
            if !self.pinned_z.is_null() {
                (self.api.cu_mem_free_host)(self.pinned_z);
            }
        }
    }
}

impl GpuWorkspace {
    fn new(api: &'static CudaApi) -> Option<Self> {
        unsafe {
            if (api.cu_ctx_set_current)(api.ctx) != 0 {
                return None;
            }
            let alloc = |bytes: usize| -> Option<CuDevicePtr> {
                let mut p = 0u64;
                ((api.cu_mem_alloc)(&mut p, bytes) == 0).then_some(p)
            };
            let mut ws = Self {
                api,
                d_z: 0,
                d_z_std: 0,
                z_cap: 0,
                d_a: 0,
                d_b: 0,
                d_c: 0,
                d_h_std: 0,
                dom_cap: 0,
                d_entries: 0,
                entries_cap: 0,
                d_counts: 0,
                d_offsets: 0,
                d_cursors: 0,
                d_block_sums: 0,
                d_block_offsets: 0,
                d_large_buckets: 0,
                d_large_partials: 0,
                d_num_large: 0,
                d_buckets: 0,
                d_partials_tri: 0,
                d_partials_run: 0,
                d_win_sums: 0,
                pinned_z: core::ptr::null_mut(),
                pinned_cap: 0,
            };
            ws.d_counts = alloc(MSM_BUCKETS * 4)?;
            ws.d_offsets = alloc((MSM_BUCKETS + 1) * 4)?;
            ws.d_cursors = alloc(MSM_BUCKETS * 4)?;
            ws.d_block_sums = alloc(MSM_SCAN_BLOCKS as usize * 4)?;
            ws.d_block_offsets = alloc(MSM_SCAN_BLOCKS as usize * 4)?;
            ws.d_large_buckets = alloc(MAX_LARGE_BUCKETS * 4)?;
            ws.d_large_partials = alloc(MAX_LARGE_BUCKETS * SPLIT_BLOCKS as usize * 256)?;
            ws.d_num_large = alloc(4)?;
            ws.d_buckets = alloc(MSM_BUCKETS * 256)?;
            ws.d_partials_tri = alloc(MSM_WINS * WIN_CHUNKS * 256)?;
            ws.d_partials_run = alloc(MSM_WINS * WIN_CHUNKS * 256)?;
            ws.d_win_sums = alloc(MSM_WINS * 256)?;
            Some(ws)
        }
    }

    fn ensure_z(&mut self, num_vars: usize) -> bool {
        let bytes = num_vars * 32;
        if bytes <= self.z_cap && bytes <= self.pinned_cap {
            return true;
        }
        unsafe {
            self.api.free_ptr(self.d_z);
            self.api.free_ptr(self.d_z_std);
            if !self.pinned_z.is_null() {
                (self.api.cu_mem_free_host)(self.pinned_z);
            }
            let cap = bytes.next_power_of_two().max(1 << 20);
            let mut z = 0u64;
            let mut zs = 0u64;
            let mut host = core::ptr::null_mut();
            if (self.api.cu_mem_alloc)(&mut z, cap) != 0
                || (self.api.cu_mem_alloc)(&mut zs, cap) != 0
                || (self.api.cu_mem_host_alloc)(&mut host, cap, 0) != 0
            {
                self.api.free_ptr(z);
                self.api.free_ptr(zs);
                if !host.is_null() {
                    (self.api.cu_mem_free_host)(host);
                }
                self.d_z = 0;
                self.d_z_std = 0;
                self.z_cap = 0;
                self.pinned_z = core::ptr::null_mut();
                self.pinned_cap = 0;
                return false;
            }
            self.d_z = z;
            self.d_z_std = zs;
            self.z_cap = cap;
            self.pinned_z = host;
            self.pinned_cap = cap;
            true
        }
    }

    fn ensure_dom(&mut self, domain_size: usize) -> bool {
        let bytes = domain_size * 32;
        if bytes <= self.dom_cap {
            return true;
        }
        unsafe {
            self.api.free_ptr(self.d_a);
            self.api.free_ptr(self.d_b);
            self.api.free_ptr(self.d_c);
            self.api.free_ptr(self.d_h_std);
            let mut a = 0u64;
            let mut b = 0u64;
            let mut c = 0u64;
            let mut h = 0u64;
            if (self.api.cu_mem_alloc)(&mut a, bytes) != 0
                || (self.api.cu_mem_alloc)(&mut b, bytes) != 0
                || (self.api.cu_mem_alloc)(&mut c, bytes) != 0
                || (self.api.cu_mem_alloc)(&mut h, bytes) != 0
            {
                self.api.free_ptr(a);
                self.api.free_ptr(b);
                self.api.free_ptr(c);
                self.api.free_ptr(h);
                self.d_a = 0;
                self.d_b = 0;
                self.d_c = 0;
                self.d_h_std = 0;
                self.dom_cap = 0;
                return false;
            }
            self.d_a = a;
            self.d_b = b;
            self.d_c = c;
            self.d_h_std = h;
            self.dom_cap = bytes;
            true
        }
    }

    fn ensure_entries(&mut self, max_points: usize) -> bool {
        let bytes = max_points * MSM_WINS * 4;
        if bytes <= self.entries_cap {
            return true;
        }
        unsafe {
            self.api.free_ptr(self.d_entries);
            let cap = bytes.next_power_of_two().max(4 << 20);
            let mut p = 0u64;
            if (self.api.cu_mem_alloc)(&mut p, cap) != 0 {
                self.d_entries = 0;
                self.entries_cap = 0;
                return false;
            }
            self.d_entries = p;
            self.entries_cap = cap;
            true
        }
    }
}

struct CudaRuntime {
    api: &'static CudaApi,
    workspace: Mutex<GpuWorkspace>,
}

#[cfg(any(windows, unix))]
fn init_cuda(ordinal: c_int) -> Option<CudaRuntime> {
    if std::env::var_os("ND_NO_GPU").is_some_and(|v| v != "0" && !v.is_empty()) {
        return None;
    }
    if CUBIN_BYTES.is_empty() {
        return None;
    }
    unsafe {
        let lib = open_cuda_lib();
        if lib.is_null() {
            return None;
        }
        let cu_init: FnCuInit = load_sym(lib, b"cuInit\0")?;
        let cu_device_get: FnCuDeviceGet = load_sym(lib, b"cuDeviceGet\0")?;
        let cu_primary_ctx_retain: FnCuDevicePrimaryCtxRetain = load_sym(lib, b"cuDevicePrimaryCtxRetain\0")?;
        let cu_ctx_set_current: FnCuCtxSetCurrent = load_sym(lib, b"cuCtxSetCurrent\0")?;
        let cu_module_load_data: FnCuModuleLoadData = load_sym(lib, b"cuModuleLoadData\0")?;
        let cu_module_get_function: FnCuModuleGetFunction = load_sym(lib, b"cuModuleGetFunction\0")?;
        let cu_mem_alloc: FnCuMemAlloc =
            load_sym(lib, b"cuMemAlloc_v2\0").or_else(|| load_sym(lib, b"cuMemAlloc\0"))?;
        let cu_mem_free: FnCuMemFree = load_sym(lib, b"cuMemFree_v2\0").or_else(|| load_sym(lib, b"cuMemFree\0"))?;
        let cu_mem_host_alloc: FnCuMemHostAlloc = load_sym(lib, b"cuMemHostAlloc\0")?;
        let cu_mem_free_host: FnCuMemFreeHost = load_sym(lib, b"cuMemFreeHost\0")?;
        let cu_memcpy_htod: FnCuMemcpyHtoD =
            load_sym(lib, b"cuMemcpyHtoD_v2\0").or_else(|| load_sym(lib, b"cuMemcpyHtoD\0"))?;
        let cu_memcpy_dtoh: FnCuMemcpyDtoH =
            load_sym(lib, b"cuMemcpyDtoH_v2\0").or_else(|| load_sym(lib, b"cuMemcpyDtoH\0"))?;
        let cu_launch_kernel: FnCuLaunchKernel = load_sym(lib, b"cuLaunchKernel\0")?;
        let cu_ctx_synchronize: FnCuCtxSynchronize = load_sym(lib, b"cuCtxSynchronize\0")?;

        if cu_init(0) != 0 {
            return None;
        }
        let mut dev: CuDevice = 0;
        if cu_device_get(&mut dev, ordinal) != 0 {
            return None;
        }
        let mut ctx: CuContext = core::ptr::null_mut();
        if cu_primary_ctx_retain(&mut ctx, dev) != 0 || cu_ctx_set_current(ctx) != 0 {
            return None;
        }
        let mut module: CuModule = core::ptr::null_mut();
        if cu_module_load_data(&mut module, CUBIN_BYTES.as_ptr() as *const c_void) != 0 {
            return None;
        }
        let get_fn = |name: &core::ffi::CStr| -> Option<CuFunction> {
            let mut f: CuFunction = core::ptr::null_mut();
            (cu_module_get_function(&mut f, module, name.as_ptr()) == 0).then_some(f)
        };
        let api: &'static CudaApi = Box::leak(Box::new(CudaApi {
            ctx,
            f_zero_u32: get_fn(c"zero_u32")?,
            f_fr_from_mont: get_fn(c"fr_from_mont")?,
            f_spmv_csr_fr: get_fn(c"spmv_csr_fr")?,
            f_ntt_dif: get_fn(c"fr_ntt_dif_stage")?,
            f_ntt_dit: get_fn(c"fr_ntt_dit_stage")?,
            f_ntt_dif_pair: get_fn(c"fr_ntt_dif_pair")?,
            f_ntt_dit_pair: get_fn(c"fr_ntt_dit_pair")?,
            f_ntt_dif_256: get_fn(c"fr_ntt_dif_256")?,
            f_ntt_dif_scale_dit_256: get_fn(c"fr_ntt_dif_scale_dit_256")?,
            f_fr_vec_mul: get_fn(c"fr_vec_mul")?,
            f_qap_combine: get_fn(c"qap_combine_ab_c")?,
            f_bitrev_unmont: get_fn(c"fr_bitrev_unmont_scale")?,
            f_msm_count: get_fn(c"msm_count_buckets")?,
            f_msm_scan_blocks: get_fn(c"msm_scan_blocks")?,
            f_msm_scan_sums: get_fn(c"msm_scan_block_sums")?,
            f_msm_add_offs: get_fn(c"msm_add_block_offsets")?,
            f_msm_scatter: get_fn(c"msm_scatter_entries")?,
            f_msm_accum_g1: get_fn(c"msm_accum_buckets_g1")?,
            f_msm_large_part_g1: get_fn(c"msm_accum_large_part_g1")?,
            f_msm_large_finish_g1: get_fn(c"msm_accum_large_finish_g1")?,
            f_msm_chunks_g1: get_fn(c"msm_reduce_chunks_g1")?,
            f_msm_wins_g1: get_fn(c"msm_reduce_wins_g1")?,
            f_msm_accum_g2: get_fn(c"msm_accum_buckets_g2")?,
            f_msm_large_part_g2: get_fn(c"msm_accum_large_part_g2")?,
            f_msm_large_finish_g2: get_fn(c"msm_accum_large_finish_g2")?,
            f_msm_chunks_g2: get_fn(c"msm_reduce_chunks_g2")?,
            f_msm_wins_g2: get_fn(c"msm_reduce_wins_g2")?,
            cu_ctx_set_current,
            cu_mem_alloc,
            cu_mem_free,
            cu_mem_host_alloc,
            cu_mem_free_host,
            cu_memcpy_htod,
            cu_memcpy_dtoh,
            cu_launch_kernel,
            cu_ctx_synchronize,
        }));
        let workspace = GpuWorkspace::new(api)?;
        Some(CudaRuntime {
            api,
            workspace: Mutex::new(workspace),
        })
    }
}

#[cfg(not(any(windows, unix)))]
fn init_cuda(_ordinal: c_int) -> Option<CudaRuntime> {
    None
}

fn ordinals(list: &str) -> Option<Vec<c_int>> {
    let mut ids = Vec::new();
    for token in list.split(',') {
        let id = token.trim().parse::<c_int>().ok()?;
        if id < 0 || ids.contains(&id) {
            return None;
        }
        ids.push(id);
    }
    Some(ids)
}

fn runtimes() -> &'static [CudaRuntime] {
    static RT: OnceLock<Vec<CudaRuntime>> = OnceLock::new();
    RT.get_or_init(|| {
        let requested = std::env::var_os("ND_CUDA_DEVICES").unwrap_or_else(|| "0".into());
        requested
            .to_str()
            .and_then(ordinals)
            .and_then(|ids| ids.into_iter().map(init_cuda).collect::<Option<Vec<_>>>())
            .unwrap_or_default()
    })
}

pub fn cuda_available() -> bool {
    !runtimes().is_empty()
}

#[test]
fn cuda_ordinals_must_be_unique() {
    assert_eq!(ordinals("3, 0,1"), Some(vec![3, 0, 1]));
    for invalid in ["", "-1", "0,0", "1,", "0,,2", "0,foo", "2147483648"] {
        assert_eq!(ordinals(invalid), None);
    }
}

struct GpuCsr {
    row_ptr: CuDevicePtr,
    col_idx: CuDevicePtr,
    coeffs: CuDevicePtr,
}

struct GpuQuery {
    bases: CuDevicePtr,
    indices: CuDevicePtr,
    len: u32,
}

pub struct GpuKey(Vec<ResidentKey>);

impl GpuKey {
    pub fn device_count(&self) -> usize {
        self.0.len()
    }
}

struct ResidentKey {
    api: &'static CudaApi,
    previous: Mutex<Option<LinearTerms>>,
    d_previous: CuDevicePtr,
    num_vars: usize,
    num_inputs: u32,
    num_constraints: u32,
    domain_size: u32,
    log_n: u32,
    max_msm_len: usize,
    shared_b_indices: bool,
    a_csr: GpuCsr,
    b_csr: GpuCsr,
    c_csr: GpuCsr,
    d_fwd_twiddles: CuDevicePtr,
    d_inv_twiddles: CuDevicePtr,
    d_coset_scales_br: CuDevicePtr,
    d_coset_inv_std: CuDevicePtr,
    d_inv_zh_div_n: CuDevicePtr,
    a_query: GpuQuery,
    b1_query: GpuQuery,
    b2_query: GpuQuery,
    l_query: GpuQuery,
    h_query: GpuQuery,
}

impl Drop for ResidentKey {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.api.cu_ctx_set_current)(self.api.ctx);
            self.api.free_ptr(self.d_previous);
            for csr in [&self.a_csr, &self.b_csr, &self.c_csr] {
                self.api.free_ptr(csr.row_ptr);
                self.api.free_ptr(csr.col_idx);
                self.api.free_ptr(csr.coeffs);
            }
            self.api.free_ptr(self.d_fwd_twiddles);
            self.api.free_ptr(self.d_inv_twiddles);
            self.api.free_ptr(self.d_coset_scales_br);
            self.api.free_ptr(self.d_coset_inv_std);
            self.api.free_ptr(self.d_inv_zh_div_n);
            for q in [
                &self.a_query,
                &self.b1_query,
                &self.b2_query,
                &self.l_query,
                &self.h_query,
            ] {
                self.api.free_ptr(q.bases);
                self.api.free_ptr(q.indices);
            }
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RawG1Affine {
    x: [u64; 4],
    y: [u64; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RawG2Affine {
    x0: [u64; 4],
    x1: [u64; 4],
    y0: [u64; 4],
    y1: [u64; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct RawG1Xyzz {
    x: [u64; 4],
    y: [u64; 4],
    zz: [u64; 4],
    zzz: [u64; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct RawG2Xyzz {
    x0: [u64; 4],
    x1: [u64; 4],
    y0: [u64; 4],
    y1: [u64; 4],
    zz0: [u64; 4],
    zz1: [u64; 4],
    zzz0: [u64; 4],
    zzz1: [u64; 4],
}

fn fq_from_raw(limbs: [u64; 4]) -> Fq {
    ark_ff::Fp(BigInt(limbs), PhantomData)
}

fn g1_from_xyzz(p: RawG1Xyzz) -> G1Projective {
    let zz = fq_from_raw(p.zz);
    if zz.is_zero() {
        return G1Projective::zero();
    }
    let zzz = fq_from_raw(p.zzz);
    let x = fq_from_raw(p.x) * zz.inverse().expect("non-zero zz");
    let y = fq_from_raw(p.y) * zzz.inverse().expect("non-zero zzz");
    G1Affine::new_unchecked(x, y).into_group()
}

fn g2_from_xyzz(p: RawG2Xyzz) -> G2Projective {
    let zz = Fq2::new(fq_from_raw(p.zz0), fq_from_raw(p.zz1));
    if zz.is_zero() {
        return G2Projective::zero();
    }
    let zzz = Fq2::new(fq_from_raw(p.zzz0), fq_from_raw(p.zzz1));
    let x = Fq2::new(fq_from_raw(p.x0), fq_from_raw(p.x1)) * zz.inverse().expect("non-zero zz");
    let y = Fq2::new(fq_from_raw(p.y0), fq_from_raw(p.y1)) * zzz.inverse().expect("non-zero zzz");
    G2Affine::new_unchecked(x, y).into_group()
}

fn bitrev(mut x: usize, bits: u32) -> usize {
    let mut r = 0usize;
    for _ in 0..bits {
        r = (r << 1) | (x & 1);
        x >>= 1;
    }
    r
}

fn upload_csr(api: &CudaApi, csr: &CsrMatrix) -> Option<GpuCsr> {
    let raw_coeffs: Vec<[u64; 4]> = csr.coeffs.iter().map(|c| c.0.0).collect();
    unsafe {
        let row_ptr = api.alloc_upload(&csr.row_ptr)?;
        let Some(col_idx) = api.alloc_upload(&csr.col_idx) else {
            api.free_ptr(row_ptr);
            return None;
        };
        let Some(coeffs) = api.alloc_upload(&raw_coeffs) else {
            api.free_ptr(row_ptr);
            api.free_ptr(col_idx);
            return None;
        };
        Some(GpuCsr {
            row_ptr,
            col_idx,
            coeffs,
        })
    }
}

fn upload_g1_query(api: &CudaApi, q: &CompactQuery<G1Affine>) -> Option<GpuQuery> {
    let raw: Vec<RawG1Affine> = q.bases.iter().map(|p| RawG1Affine { x: p.x.0.0, y: p.y.0.0 }).collect();
    unsafe {
        let bases = api.alloc_upload(&raw)?;
        let Some(indices) = api.alloc_upload(&q.indices) else {
            api.free_ptr(bases);
            return None;
        };
        Some(GpuQuery {
            bases,
            indices,
            len: q.bases.len() as u32,
        })
    }
}

fn upload_g2_query(api: &CudaApi, q: &CompactQuery<G2Affine>) -> Option<GpuQuery> {
    let raw: Vec<RawG2Affine> = q
        .bases
        .iter()
        .map(|p| RawG2Affine {
            x0: p.x.c0.0.0,
            x1: p.x.c1.0.0,
            y0: p.y.c0.0.0,
            y1: p.y.c1.0.0,
        })
        .collect();
    unsafe {
        let bases = api.alloc_upload(&raw)?;
        let Some(indices) = api.alloc_upload(&q.indices) else {
            api.free_ptr(bases);
            return None;
        };
        Some(GpuQuery {
            bases,
            indices,
            len: q.bases.len() as u32,
        })
    }
}

#[allow(clippy::too_many_arguments)]
pub fn upload_key(
    num_inputs: usize,
    num_vars: usize,
    num_constraints: usize,
    domain_size: usize,
    a_csr: &CsrMatrix,
    b_csr: &CsrMatrix,
    c_csr: &CsrMatrix,
    a_query: &CompactQuery<G1Affine>,
    b1_query: &CompactQuery<G1Affine>,
    b2_query: &CompactQuery<G2Affine>,
    l_query: &CompactQuery<G1Affine>,
    h_query: &CompactQuery<G1Affine>,
) -> Option<GpuKey> {
    if !domain_size.is_power_of_two() || domain_size < 4 {
        return None;
    }
    let devices = runtimes();
    if devices.is_empty() {
        return None;
    }

    let domain = GeneralEvaluationDomain::<Fr>::new(domain_size)?;
    if domain.size() != domain_size {
        return None;
    }
    let log_n = domain_size.trailing_zeros();
    let omega = domain.group_gen();
    let omega_inv = domain.group_gen_inv();
    let half = domain_size / 2;

    let mut fwd_tw = Vec::with_capacity(half);
    let mut inv_tw = Vec::with_capacity(half);
    let (mut cur_f, mut cur_i) = (Fr::one(), Fr::one());
    for _ in 0..half {
        fwd_tw.push(cur_f.0.0);
        inv_tw.push(cur_i.0.0);
        cur_f *= omega;
        cur_i *= omega_inv;
    }

    let n_inv = Fr::from(domain_size as u64).inverse()?;
    let g = Fr::GENERATOR;
    let g_inv = g.inverse()?;
    let mut coset_scales_br = vec![[0u64; 4]; domain_size];
    let mut coset_inv_std = Vec::with_capacity(domain_size);
    let (mut cur_g, mut cur_gi) = (n_inv, Fr::one());
    for i in 0..domain_size {
        coset_scales_br[bitrev(i, log_n)] = cur_g.0.0;

        coset_inv_std.push(cur_gi.into_bigint().0);
        cur_g *= g;
        cur_gi *= g_inv;
    }

    let inv_zh_div_n = (domain.evaluate_vanishing_polynomial(g).inverse()? * n_inv).0.0;

    let max_msm_len = [
        a_query.bases.len(),
        b1_query.bases.len(),
        b2_query.bases.len(),
        l_query.bases.len(),
        h_query.bases.len(),
    ]
    .into_iter()
    .max()
    .unwrap_or(0);

    let empty_csr = || GpuCsr {
        row_ptr: 0,
        col_idx: 0,
        coeffs: 0,
    };
    let empty_q = || GpuQuery {
        bases: 0,
        indices: 0,
        len: 0,
    };
    let upload = |rt: &CudaRuntime| {
        let _guard = rt.workspace.lock().ok()?;
        let api = rt.api;
        if unsafe { (api.cu_ctx_set_current)(api.ctx) } != 0 {
            return None;
        }
        let mut key = ResidentKey {
            api,
            previous: Mutex::new(None),
            d_previous: 0,
            num_vars,
            num_inputs: num_inputs as u32,
            num_constraints: num_constraints as u32,
            domain_size: domain_size as u32,
            log_n,
            max_msm_len,
            shared_b_indices: b1_query.indices == b2_query.indices,
            a_csr: empty_csr(),
            b_csr: empty_csr(),
            c_csr: empty_csr(),
            d_fwd_twiddles: 0,
            d_inv_twiddles: 0,
            d_coset_scales_br: 0,
            d_coset_inv_std: 0,
            d_inv_zh_div_n: 0,
            a_query: empty_q(),
            b1_query: empty_q(),
            b2_query: empty_q(),
            l_query: empty_q(),
            h_query: empty_q(),
        };
        key.a_csr = upload_csr(api, a_csr)?;
        key.b_csr = upload_csr(api, b_csr)?;
        key.c_csr = upload_csr(api, c_csr)?;
        key.a_query = upload_g1_query(api, a_query)?;
        key.b1_query = upload_g1_query(api, b1_query)?;
        key.b2_query = upload_g2_query(api, b2_query)?;
        key.l_query = upload_g1_query(api, l_query)?;
        key.h_query = upload_g1_query(api, h_query)?;
        key.d_fwd_twiddles = unsafe { api.alloc_upload(&fwd_tw)? };
        key.d_inv_twiddles = unsafe { api.alloc_upload(&inv_tw)? };
        key.d_coset_scales_br = unsafe { api.alloc_upload(&coset_scales_br)? };
        key.d_coset_inv_std = unsafe { api.alloc_upload(&coset_inv_std)? };
        key.d_inv_zh_div_n = unsafe { api.alloc_upload(&[inv_zh_div_n])? };
        if std::env::var_os("ND_NO_MSM_REUSE").is_none() {
            let mut buf = 0u64;
            if unsafe { (api.cu_mem_alloc)(&mut buf, num_vars.checked_mul(32)?) } == 0 {
                key.d_previous = buf;
            }
        }

        Some(key)
    };
    devices.iter().map(upload).collect::<Option<Vec<_>>>().map(GpuKey)
}

struct LinearTerms {
    a: G1Projective,
    b1: G1Projective,
    b2: G2Projective,
    l: G1Projective,
}

pub struct GpuMsmResults {
    pub a_acc: G1Projective,
    pub b1_acc: G1Projective,
    pub b2_acc: G2Projective,
    pub l_acc: G1Projective,
    pub h_acc: G1Projective,
}

unsafe fn global_stages(api: &CudaApi, data: CuDevicePtr, twiddles: CuDevicePtr, log_n: u32, inverse: bool) -> bool {
    let start = if log_n >= 8 { 8 } else { 0 };
    let stages = (log_n - start).div_ceil(2);
    for step in 0..stages {
        let index = if inverse { stages - step - 1 } else { step };
        let shift = start + 2 * index;
        let paired = shift + 1 < log_n;
        let width = if paired { 2 } else { 1 };
        let stride = log_n - shift - width;
        let count = 1u32 << (log_n - width);
        let kernel = match (inverse, paired) {
            (true, true) => api.f_ntt_dif_pair,
            (true, false) => api.f_ntt_dif,
            (false, true) => api.f_ntt_dit_pair,
            (false, false) => api.f_ntt_dit,
        };
        let threads = if paired { 128 } else { 256 };
        let mut args: [*mut c_void; 5] = [
            &data as *const _ as *mut c_void,
            &twiddles as *const _ as *mut c_void,
            &shift as *const _ as *mut c_void,
            &stride as *const _ as *mut c_void,
            &count as *const _ as *mut c_void,
        ];
        if !unsafe { api.launch(kernel, count.div_ceil(threads), threads, &mut args) } {
            return false;
        }
    }
    true
}

unsafe fn run_dif_intt(api: &CudaApi, data: CuDevicePtr, inv_tw: CuDevicePtr, log_n: u32, domain_size: u32) -> bool {
    if !unsafe { global_stages(api, data, inv_tw, log_n, true) } {
        return false;
    }
    if log_n < 8 {
        return true;
    }
    let mut args: [*mut c_void; 3] = [
        &data as *const _ as *mut c_void,
        &inv_tw as *const _ as *mut c_void,
        &log_n as *const _ as *mut c_void,
    ];
    unsafe { api.launch(api.f_ntt_dif_256, domain_size / 256, 128, &mut args) }
}

unsafe fn run_coset_lde(
    api: &CudaApi,
    data: CuDevicePtr,
    inv_tw: CuDevicePtr,
    fwd_tw: CuDevicePtr,
    scales_br: CuDevicePtr,
    log_n: u32,
    domain_size: u32,
) -> bool {
    if !unsafe { global_stages(api, data, inv_tw, log_n, true) } {
        return false;
    }
    if log_n >= 8 {
        let mut args_fused: [*mut c_void; 5] = [
            &data as *const _ as *mut c_void,
            &inv_tw as *const _ as *mut c_void,
            &fwd_tw as *const _ as *mut c_void,
            &scales_br as *const _ as *mut c_void,
            &log_n as *const _ as *mut c_void,
        ];
        if !unsafe { api.launch(api.f_ntt_dif_scale_dit_256, domain_size / 256, 128, &mut args_fused) } {
            return false;
        }
    } else {
        let mut args: [*mut c_void; 3] = [
            &data as *const _ as *mut c_void,
            &scales_br as *const _ as *mut c_void,
            &domain_size as *const _ as *mut c_void,
        ];
        if !unsafe { api.launch(api.f_fr_vec_mul, domain_size.div_ceil(256), 256, &mut args) } {
            return false;
        }
    }
    unsafe { global_stages(api, data, fwd_tw, log_n, false) }
}

unsafe fn run_msm_common(ws: &GpuWorkspace, scalars: CuDevicePtr, indices: CuDevicePtr, len: u32) -> bool {
    let api = ws.api;

    let n_counts = MSM_BUCKETS as u32;
    let mut z1: [*mut c_void; 2] = [
        &ws.d_counts as *const _ as *mut c_void,
        &n_counts as *const _ as *mut c_void,
    ];
    if !unsafe { api.launch(api.f_zero_u32, n_counts.div_ceil(256), 256, &mut z1) } {
        return false;
    }
    let one = 1u32;
    let mut z2: [*mut c_void; 2] = [
        &ws.d_num_large as *const _ as *mut c_void,
        &one as *const _ as *mut c_void,
    ];
    if !unsafe { api.launch(api.f_zero_u32, 1, 1, &mut z2) } {
        return false;
    }

    let grid_n = len.div_ceil(256);
    let mut a_cnt: [*mut c_void; 4] = [
        &scalars as *const _ as *mut c_void,
        &indices as *const _ as *mut c_void,
        &ws.d_counts as *const _ as *mut c_void,
        &len as *const _ as *mut c_void,
    ];
    if !unsafe { api.launch(api.f_msm_count, grid_n, 256, &mut a_cnt) } {
        return false;
    }

    let mut a_sb: [*mut c_void; 3] = [
        &ws.d_counts as *const _ as *mut c_void,
        &ws.d_offsets as *const _ as *mut c_void,
        &ws.d_block_sums as *const _ as *mut c_void,
    ];
    if !unsafe { api.launch(api.f_msm_scan_blocks, MSM_SCAN_BLOCKS, 256, &mut a_sb) } {
        return false;
    }
    let mut a_ss: [*mut c_void; 3] = [
        &ws.d_block_sums as *const _ as *mut c_void,
        &ws.d_block_offsets as *const _ as *mut c_void,
        &ws.d_offsets as *const _ as *mut c_void,
    ];
    if !unsafe { api.launch(api.f_msm_scan_sums, 1, 1024, &mut a_ss) } {
        return false;
    }
    let mut a_ao: [*mut c_void; 4] = [
        &ws.d_offsets as *const _ as *mut c_void,
        &ws.d_cursors as *const _ as *mut c_void,
        &ws.d_block_offsets as *const _ as *mut c_void,
        &ws.d_counts as *const _ as *mut c_void,
    ];
    if !unsafe { api.launch(api.f_msm_add_offs, MSM_SCAN_BLOCKS, 256, &mut a_ao) } {
        return false;
    }

    let mut a_sc: [*mut c_void; 5] = [
        &scalars as *const _ as *mut c_void,
        &indices as *const _ as *mut c_void,
        &ws.d_cursors as *const _ as *mut c_void,
        &ws.d_entries as *const _ as *mut c_void,
        &len as *const _ as *mut c_void,
    ];
    unsafe { api.launch(api.f_msm_scatter, grid_n, 256, &mut a_sc) }
}

unsafe fn run_msm_g1(ws: &GpuWorkspace, q: &GpuQuery, scalars: CuDevicePtr) -> Option<G1Projective> {
    if q.len == 0 {
        return Some(G1Projective::zero());
    }
    let api = ws.api;
    if !unsafe { run_msm_common(ws, scalars, q.indices, q.len) } {
        return None;
    }
    let mut a_acc: [*mut c_void; 7] = [
        &q.bases as *const _ as *mut c_void,
        &ws.d_offsets as *const _ as *mut c_void,
        &ws.d_entries as *const _ as *mut c_void,
        &ws.d_buckets as *const _ as *mut c_void,
        &ws.d_large_buckets as *const _ as *mut c_void,
        &ws.d_num_large as *const _ as *mut c_void,
        &ws.d_counts as *const _ as *mut c_void,
    ];
    if !unsafe { api.launch(api.f_msm_accum_g1, MSM_SCAN_BLOCKS * 4, 64, &mut a_acc) } {
        return None;
    }
    let mut a_lp: [*mut c_void; 6] = [
        &q.bases as *const _ as *mut c_void,
        &ws.d_offsets as *const _ as *mut c_void,
        &ws.d_entries as *const _ as *mut c_void,
        &ws.d_large_partials as *const _ as *mut c_void,
        &ws.d_large_buckets as *const _ as *mut c_void,
        &ws.d_num_large as *const _ as *mut c_void,
    ];
    if !unsafe { api.launch2d(api.f_msm_large_part_g1, SPLIT_BLOCKS, 32, 128, &mut a_lp) } {
        return None;
    }
    let mut a_lf: [*mut c_void; 4] = [
        &ws.d_large_partials as *const _ as *mut c_void,
        &ws.d_buckets as *const _ as *mut c_void,
        &ws.d_large_buckets as *const _ as *mut c_void,
        &ws.d_num_large as *const _ as *mut c_void,
    ];
    if !unsafe { api.launch(api.f_msm_large_finish_g1, 64, SPLIT_BLOCKS, &mut a_lf) } {
        return None;
    }
    let mut a_rc: [*mut c_void; 3] = [
        &ws.d_buckets as *const _ as *mut c_void,
        &ws.d_partials_tri as *const _ as *mut c_void,
        &ws.d_partials_run as *const _ as *mut c_void,
    ];
    let n_chunks = (MSM_WINS * WIN_CHUNKS) as u32;
    if !unsafe { api.launch(api.f_msm_chunks_g1, n_chunks.div_ceil(128), 128, &mut a_rc) } {
        return None;
    }
    let mut a_rw: [*mut c_void; 3] = [
        &ws.d_partials_tri as *const _ as *mut c_void,
        &ws.d_partials_run as *const _ as *mut c_void,
        &ws.d_win_sums as *const _ as *mut c_void,
    ];
    if !unsafe { api.launch(api.f_msm_wins_g1, MSM_WINS as u32, 32, &mut a_rw) } {
        return None;
    }
    let mut host_wins = [RawG1Xyzz::default(); MSM_WINS];
    if unsafe {
        (api.cu_memcpy_dtoh)(
            host_wins.as_mut_ptr() as *mut c_void,
            ws.d_win_sums,
            core::mem::size_of_val(&host_wins),
        )
    } != 0
    {
        return None;
    }
    let mut acc = G1Projective::zero();
    for w in (0..MSM_WINS).rev() {
        for _ in 0..MSM_W {
            acc.double_in_place();
        }
        acc += g1_from_xyzz(host_wins[w]);
    }
    Some(acc)
}

unsafe fn run_msm_g2(ws: &GpuWorkspace, q: &GpuQuery, scalars: CuDevicePtr, reuse_b1: bool) -> Option<G2Projective> {
    if q.len == 0 {
        return Some(G2Projective::zero());
    }
    let api = ws.api;
    let profile = std::env::var_os("ND_GPU_DETAIL").is_some();
    let start = std::time::Instant::now();
    let stamp = || {
        if profile && unsafe { (api.cu_ctx_synchronize)() } != 0 {
            return None;
        }
        Some(start.elapsed())
    };
    if reuse_b1 {
        let one = 1u32;
        let mut reset = [
            &ws.d_num_large as *const _ as *mut c_void,
            &one as *const _ as *mut c_void,
        ];
        if !unsafe { api.launch(api.f_zero_u32, 1, 1, &mut reset) } {
            return None;
        }
    } else if !unsafe { run_msm_common(ws, scalars, q.indices, q.len) } {
        return None;
    }
    let common = stamp()?;
    let mut a_acc: [*mut c_void; 7] = [
        &q.bases as *const _ as *mut c_void,
        &ws.d_offsets as *const _ as *mut c_void,
        &ws.d_entries as *const _ as *mut c_void,
        &ws.d_buckets as *const _ as *mut c_void,
        &ws.d_large_buckets as *const _ as *mut c_void,
        &ws.d_num_large as *const _ as *mut c_void,
        &ws.d_counts as *const _ as *mut c_void,
    ];
    if !unsafe { api.launch(api.f_msm_accum_g2, MSM_SCAN_BLOCKS * 4, 64, &mut a_acc) } {
        return None;
    }
    let small = stamp()?;
    let mut a_lp: [*mut c_void; 6] = [
        &q.bases as *const _ as *mut c_void,
        &ws.d_offsets as *const _ as *mut c_void,
        &ws.d_entries as *const _ as *mut c_void,
        &ws.d_large_partials as *const _ as *mut c_void,
        &ws.d_large_buckets as *const _ as *mut c_void,
        &ws.d_num_large as *const _ as *mut c_void,
    ];
    if !unsafe { api.launch2d(api.f_msm_large_part_g2, SPLIT_BLOCKS, 32, 128, &mut a_lp) } {
        return None;
    }
    let large = stamp()?;
    let mut a_lf: [*mut c_void; 4] = [
        &ws.d_large_partials as *const _ as *mut c_void,
        &ws.d_buckets as *const _ as *mut c_void,
        &ws.d_large_buckets as *const _ as *mut c_void,
        &ws.d_num_large as *const _ as *mut c_void,
    ];
    if !unsafe { api.launch(api.f_msm_large_finish_g2, 64, SPLIT_BLOCKS, &mut a_lf) } {
        return None;
    }
    let finish = stamp()?;
    let mut a_rc: [*mut c_void; 3] = [
        &ws.d_buckets as *const _ as *mut c_void,
        &ws.d_partials_tri as *const _ as *mut c_void,
        &ws.d_partials_run as *const _ as *mut c_void,
    ];
    let n_chunks = (MSM_WINS * WIN_CHUNKS) as u32;
    if !unsafe { api.launch(api.f_msm_chunks_g2, n_chunks.div_ceil(128), 128, &mut a_rc) } {
        return None;
    }
    let chunks = stamp()?;
    let mut a_rw: [*mut c_void; 3] = [
        &ws.d_partials_tri as *const _ as *mut c_void,
        &ws.d_partials_run as *const _ as *mut c_void,
        &ws.d_win_sums as *const _ as *mut c_void,
    ];
    if !unsafe { api.launch(api.f_msm_wins_g2, MSM_WINS as u32, 32, &mut a_rw) } {
        return None;
    }
    if profile {
        eprintln!(
            "g2 n={} scatter_us={} small_us={} large_us={} finish_us={} col_us={} win_us={}",
            q.len,
            common.as_micros(),
            (small - common).as_micros(),
            (large - small).as_micros(),
            (finish - large).as_micros(),
            (chunks - finish).as_micros(),
            (stamp()? - chunks).as_micros()
        );
    }
    let mut host_wins = [RawG2Xyzz::default(); MSM_WINS];
    if unsafe {
        (api.cu_memcpy_dtoh)(
            host_wins.as_mut_ptr() as *mut c_void,
            ws.d_win_sums,
            core::mem::size_of_val(&host_wins),
        )
    } != 0
    {
        return None;
    }
    let mut acc = G2Projective::zero();
    for w in (0..MSM_WINS).rev() {
        for _ in 0..MSM_W {
            acc.double_in_place();
        }
        acc += g2_from_xyzz(host_wins[w]);
    }
    Some(acc)
}

pub fn prove_on_gpu(key: &GpuKey, full_assignment: &[Fr]) -> Option<GpuMsmResults> {
    let profile = std::env::var_os("ND_GPU_TIMINGS").is_some();
    let start = std::time::Instant::now();
    let num_vars = full_assignment.len();
    if num_vars == 0 || num_vars != key.0.first()?.num_vars {
        return None;
    }

    let devices = runtimes();
    let (index, mut ws) = devices
        .iter()
        .enumerate()
        .find_map(|(i, rt)| rt.workspace.try_lock().ok().map(|ws| (i, ws)))
        .or_else(|| Some((0, devices.first()?.workspace.lock().ok()?)))?;
    let key = key.0.get(index)?;
    let api = ws.api;
    debug_assert!(core::ptr::eq(api, key.api));
    let dom = key.domain_size as usize;

    unsafe {
        if (api.cu_ctx_set_current)(api.ctx) != 0 {
            return None;
        }
        if !ws.ensure_z(num_vars) || !ws.ensure_dom(dom) || !ws.ensure_entries(key.max_msm_len) {
            return None;
        }

        let z_bytes = num_vars * 32;
        core::ptr::copy_nonoverlapping(full_assignment.as_ptr() as *const u8, ws.pinned_z as *mut u8, z_bytes);
        if (api.cu_memcpy_htod)(ws.d_z, ws.pinned_z as *const c_void, z_bytes) != 0 {
            return None;
        }

        let mut cache = key.previous.lock().ok()?;
        let previous = cache.take();
        let delta = u32::from(previous.is_some());
        let n_vars_u32 = num_vars as u32;
        let mut a_um: [*mut c_void; 5] = [
            &ws.d_z as *const _ as *mut c_void,
            &ws.d_z_std as *const _ as *mut c_void,
            &n_vars_u32 as *const _ as *mut c_void,
            &key.d_previous as *const _ as *mut c_void,
            &delta as *const _ as *mut c_void,
        ];
        if !api.launch(api.f_fr_from_mont, n_vars_u32.div_ceil(256), 256, &mut a_um) {
            return None;
        }

        let grid_dom = key.domain_size.div_ceil(256);
        let zero_u32 = 0u32;
        for (csr, out, copy_in) in [
            (&key.a_csr, ws.d_a, key.num_inputs),
            (&key.b_csr, ws.d_b, zero_u32),
            (&key.c_csr, ws.d_c, zero_u32),
        ] {
            let mut a_sp: [*mut c_void; 8] = [
                &csr.row_ptr as *const _ as *mut c_void,
                &csr.col_idx as *const _ as *mut c_void,
                &csr.coeffs as *const _ as *mut c_void,
                &ws.d_z as *const _ as *mut c_void,
                &out as *const _ as *mut c_void,
                &key.num_constraints as *const _ as *mut c_void,
                &key.domain_size as *const _ as *mut c_void,
                &copy_in as *const _ as *mut c_void,
            ];
            if !api.launch(api.f_spmv_csr_fr, grid_dom, 256, &mut a_sp) {
                return None;
            }
        }

        for buf in [ws.d_a, ws.d_b, ws.d_c] {
            if !run_coset_lde(
                api,
                buf,
                key.d_inv_twiddles,
                key.d_fwd_twiddles,
                key.d_coset_scales_br,
                key.log_n,
                key.domain_size,
            ) {
                return None;
            }
        }

        let mut a_comb: [*mut c_void; 5] = [
            &ws.d_a as *const _ as *mut c_void,
            &ws.d_b as *const _ as *mut c_void,
            &ws.d_c as *const _ as *mut c_void,
            &key.d_inv_zh_div_n as *const _ as *mut c_void,
            &key.domain_size as *const _ as *mut c_void,
        ];
        if !api.launch(api.f_qap_combine, grid_dom, 256, &mut a_comb) {
            return None;
        }
        if !run_dif_intt(api, ws.d_a, key.d_inv_twiddles, key.log_n, key.domain_size) {
            return None;
        }
        let mut a_br: [*mut c_void; 5] = [
            &ws.d_a as *const _ as *mut c_void,
            &ws.d_h_std as *const _ as *mut c_void,
            &key.d_coset_inv_std as *const _ as *mut c_void,
            &key.log_n as *const _ as *mut c_void,
            &key.domain_size as *const _ as *mut c_void,
        ];
        if !api.launch(api.f_bitrev_unmont, grid_dom, 256, &mut a_br) {
            return None;
        }

        if profile && (api.cu_ctx_synchronize)() != 0 {
            return None;
        }
        let ntt = start.elapsed();
        let mut a_acc = run_msm_g1(&ws, &key.a_query, ws.d_z_std)?;
        let a = start.elapsed();
        let mut b1_acc = run_msm_g1(&ws, &key.b1_query, ws.d_z_std)?;
        let b1 = start.elapsed();
        let mut b2_acc = run_msm_g2(&ws, &key.b2_query, ws.d_z_std, key.shared_b_indices)?;
        let b2 = start.elapsed();
        let mut l_acc = run_msm_g1(&ws, &key.l_query, ws.d_z_std)?;
        let l = start.elapsed();
        let h_acc = run_msm_g1(&ws, &key.h_query, ws.d_h_std)?;
        let h = start.elapsed();
        if profile {
            eprintln!(
                "gpu dom={dom} ntt_us={} a_us={} b1_us={} l_us={} h_us={} b2_us={}",
                ntt.as_micros(),
                (a - ntt).as_micros(),
                (b1 - a).as_micros(),
                (l - b2).as_micros(),
                (h - l).as_micros(),
                (b2 - b1).as_micros()
            );
        }

        if (api.cu_ctx_synchronize)() != 0 {
            return None;
        }

        if let Some(old) = previous {
            a_acc += old.a;
            b1_acc += old.b1;
            b2_acc += old.b2;
            l_acc += old.l;
        }
        if key.d_previous != 0 {
            *cache = Some(LinearTerms {
                a: a_acc,
                b1: b1_acc,
                b2: b2_acc,
                l: l_acc,
            });
        }
        Some(GpuMsmResults {
            a_acc,
            b1_acc,
            b2_acc,
            l_acc,
            h_acc,
        })
    }
}
