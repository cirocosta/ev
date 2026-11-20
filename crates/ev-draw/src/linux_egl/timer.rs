//! Optional draw-pass duration in the GL timestamp domain, not scanout.
use glow::HasContext;

#[derive(Clone, Copy)]
pub(super) struct Timer {
    begin: glow::Query,
    end: glow::Query,
}

impl Timer {
    pub(super) fn new(gl: &glow::Context) -> Result<Self, String> {
        // SAFETY: renderer exclusively owns the current GL 4.3 context.
        unsafe {
            let begin = gl.create_query()?;
            match gl.create_query() {
                Ok(end) => Ok(Self { begin, end }),
                Err(error) => {
                    gl.delete_query(begin);
                    Err(error)
                }
            }
        }
    }

    pub(super) fn start(self, gl: &glow::Context) {
        // SAFETY: live query on this context. The slot isn't resubmitted
        // until its fence retires, so there is no outstanding reuse.
        unsafe { gl.query_counter(self.begin, glow::TIMESTAMP) };
    }

    pub(super) fn stop(self, gl: &glow::Context) {
        // SAFETY: the same exclusive slot and context as start.
        unsafe { gl.query_counter(self.end, glow::TIMESTAMP) };
    }

    pub(super) fn try_result(self, gl: &glow::Context) -> Option<u64> {
        // SAFETY: called only on retirement of this slot's fence. Query
        // storage is owned by this context; never use a blocking result
        // read if the driver does not yet report availability.
        unsafe {
            for query in [self.begin, self.end] {
                if gl.get_query_parameter_u32(query, glow::QUERY_RESULT_AVAILABLE) == 0 {
                    return None;
                }
            }
            let read = |query| {
                let mut ns = 0_u64;
                // glow exposes the native pointer as a usize (offset
                // when a GL_QUERY_BUFFER is bound). This renderer never
                // binds that target; the argument is a writable pointer.
                gl.get_query_parameter_u64_with_offset(
                    query,
                    glow::QUERY_RESULT,
                    (&mut ns as *mut u64) as usize,
                );
                ns
            };
            let a = read(self.begin);
            let b = read(self.end);
            b.checked_sub(a)
        }
    }
}
