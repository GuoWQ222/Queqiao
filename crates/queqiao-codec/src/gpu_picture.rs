//! NVDEC's decoded pictures kept on the GPU (Linux; nvdec_linux.rs): each is copied from the decoder's surface into
//! GPU memory of its own (a copy on the GPU, a few tens of microseconds for 2560x1440), so the decoder's surface is
//! free again at once and the picture can wait for the presenter. The presenter's OpenGL textures are registered with
//! CUDA (`GlTargets`) and filled from it on the GPU; where they cannot be (OpenGL on another GPU, no interop), the
//! picture is copied into memory (`GpuPicture::download`) as NVDEC's pictures all were before (2026-12-03: 6.2 ms to
//! decode and copy out a 2560x1440 4:4:4 picture, 3 ms more to upload it to OpenGL again).
//!
//! The memory is reused: a picture given back (dropped) goes to its pool for the next one of the same size.

use std::sync::{Arc, Mutex};

use crate::cuda::{CopySource, CuDevicePtr, CuGraphicsResource, Cuda};

/// The most unused pictures' memory a pool keeps (more go back to CUDA).
const KEPT: usize = 4;

/// GPU memory for pictures of one decoder: its CUDA context and the memory given back.
pub(crate) struct Pool {
    pub(crate) cuda: Arc<Cuda>,
    /// Memory given back.
    free: Mutex<Vec<Memory>>,
}

/// GPU memory of a picture: its address, its rows' pitch and the (bytes a row, rows) it was made for.
#[derive(Clone, Copy)]
struct Memory {
    pointer: CuDevicePtr,
    pitch: usize,
    size: (usize, usize),
}

impl Pool {
    pub(crate) fn new(cuda: Arc<Cuda>) -> Arc<Pool> {
        Arc::new(Pool {
            cuda,
            free: Mutex::new(Vec::new()),
        })
    }

    /// A picture's memory: `rows` rows of `row` bytes, given back to the pool when the picture is dropped. Its planes
    /// as (first row, bytes a row, rows).
    pub(crate) fn picture(
        self: &Arc<Pool>,
        row: usize,
        rows: usize,
        planes: Vec<(usize, usize, usize)>,
    ) -> Result<GpuPicture, String> {
        let reused = {
            let mut free = self.free.lock().unwrap();
            free.iter()
                .position(|memory| memory.size == (row, rows))
                .map(|index| free.swap_remove(index))
        };
        let (pointer, pitch) = match reused {
            Some(memory) => (memory.pointer, memory.pitch),
            None => self.cuda.alloc_pitch(row, rows)?,
        };
        Ok(GpuPicture {
            pool: self.clone(),
            pointer,
            pitch,
            size: (row, rows),
            planes,
        })
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        for memory in self.free.get_mut().unwrap().drain(..) {
            self.cuda.free(memory.pointer);
        }
    }
}

/// A decoded picture in GPU memory: its planes one below the other, rows `pitch` bytes apart.
pub struct GpuPicture {
    pool: Arc<Pool>,
    pointer: CuDevicePtr,
    pitch: usize,
    size: (usize, usize),
    planes: Vec<(usize, usize, usize)>,
}

impl GpuPicture {
    /// Its planes: (bytes a row, rows) of each, in order (luma, then the U V pairs or U and V).
    pub fn planes(&self) -> Vec<(usize, usize)> {
        self.planes
            .iter()
            .map(|&(_, row, rows)| (row, rows))
            .collect()
    }

    /// Where plane `index` starts and its rows' pitch.
    pub(crate) fn plane_at(&self, index: usize) -> (CuDevicePtr, usize) {
        let first = self.planes[index].0;
        (self.pointer + (first * self.pitch) as u64, self.pitch)
    }

    /// The planes copied into `out` one after another, each row `row` bytes (as the picture's `pitch` says).
    pub fn download(&self, out: &mut Vec<u8>) -> Result<(), String> {
        let total: usize = self.planes.iter().map(|&(_, row, rows)| row * rows).sum();
        out.resize(total, 0);
        let mut rest = out.as_mut_slice();
        for index in 0..self.planes.len() {
            let (_, row, rows) = self.planes[index];
            let (target, after) = rest.split_at_mut(row * rows);
            rest = after;
            let (source, pitch) = self.plane_at(index);
            self.pool
                .cuda
                .download(source, pitch, target, row, row, rows)?;
        }
        Ok(())
    }
}

impl Drop for GpuPicture {
    fn drop(&mut self) {
        let mut free = self.pool.free.lock().unwrap();
        if free.len() < KEPT {
            free.push(Memory {
                pointer: self.pointer,
                pitch: self.pitch,
                size: self.size,
            });
        } else {
            drop(free);
            self.pool.cuda.free(self.pointer);
        }
    }
}

/// OpenGL textures CUDA fills with pictures' planes on the GPU: the presenter's, one per plane, each as big as its
/// plane (in bytes a row and rows) and of a format CUDA writes (R8, RG8, R16, RG16).
pub struct GlTargets {
    cuda: Arc<Cuda>,
    resources: Vec<CuGraphicsResource>,
}

impl GlTargets {
    /// `textures` registered with `picture`'s CUDA context (their OpenGL context current on this thread). An error
    /// where CUDA cannot write them: OpenGL on another GPU, a driver without the interop.
    pub fn new(picture: &GpuPicture, textures: &[u32]) -> Result<GlTargets, String> {
        let cuda = picture.pool.cuda.clone();
        let mut targets = GlTargets {
            cuda,
            resources: Vec::new(),
        };
        for &texture in textures {
            let resource = targets.cuda.register_gl_target(texture)?;
            targets.resources.push(resource);
        }
        Ok(targets)
    }

    /// Whether `picture` is on the CUDA context these textures were registered with (a new decoder has its own).
    pub fn takes(&self, picture: &GpuPicture) -> bool {
        Arc::ptr_eq(&self.cuda, &picture.pool.cuda)
    }

    /// The textures filled with `picture`'s planes (their OpenGL context current on this thread); done when it returns.
    pub fn fill(&self, picture: &GpuPicture) -> Result<(), String> {
        if !self.takes(picture) || picture.planes.len() != self.resources.len() {
            return Err("a picture of another decoder or shape".into());
        }
        let sources: Vec<CopySource> = (0..picture.planes.len())
            .map(|index| {
                let (source, pitch) = picture.plane_at(index);
                let (_, width_bytes, rows) = picture.planes[index];
                CopySource {
                    source,
                    pitch,
                    width_bytes,
                    rows,
                }
            })
            .collect();
        self.cuda.fill_textures(&self.resources, &sources)
    }
}

impl Drop for GlTargets {
    fn drop(&mut self) {
        for &resource in &self.resources {
            self.cuda.unregister(resource);
        }
    }
}

/// `picture` (in memory, `size` shown) copied to the GPU as NVDEC's pictures are, on a CUDA context of its own: for
/// checks of the presenter without a decoder (queqiao-display's linux_present_probe).
pub fn copy_to_gpu(
    picture: &crate::linux_decode::Picture,
    (width, height): (usize, usize),
) -> Result<crate::linux_decode::Picture, String> {
    use crate::linux_decode::{Picture, PictureFormat};
    let sample = match picture.format {
        PictureFormat::Nv12 | PictureFormat::Yuv444 => 1,
        PictureFormat::P016 | PictureFormat::Yuv444P16 => 2,
    };
    let row = width * sample;
    // (where the plane starts in memory, rows) of each.
    let in_memory: Vec<(usize, usize)> = match picture.format {
        PictureFormat::Nv12 | PictureFormat::P016 => {
            vec![(0, height), (picture.pitch * picture.rows, height / 2)]
        }
        PictureFormat::Yuv444 | PictureFormat::Yuv444P16 => (0..3)
            .map(|plane| (plane * picture.pitch * picture.rows, height))
            .collect(),
    };
    let mut below = 0;
    let layout: Vec<(usize, usize, usize)> = in_memory
        .iter()
        .map(|&(_, rows)| {
            below += rows;
            (below - rows, row, rows)
        })
        .collect();
    let pool = Pool::new(Arc::new(Cuda::open(0)?));
    let gpu = pool.picture(row, below, layout)?;
    for (index, &(offset, rows)) in in_memory.iter().enumerate() {
        let (target, pitch) = gpu.plane_at(index);
        let source = picture
            .data
            .get(offset..)
            .ok_or("a picture smaller than its planes")?;
        pool.cuda
            .upload(source, picture.pitch, target, pitch, row, rows)?;
    }
    Ok(Picture {
        data: Vec::new(),
        pitch: row,
        rows: height,
        format: picture.format,
        gpu: Some(gpu),
    })
}
