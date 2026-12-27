use super::*;

impl Engine {
    pub fn read_preview(&mut self) -> Option<(Vec<u8>, u32, u32)> {
        self.gl.make_current();
        let w = self.preview_target.width;
        let h = self.preview_target.height;
        let mut buf = vec![0u8; (w * h * 4) as usize];
        if self.gl.read_target(&self.preview_target, &mut buf) {
            Some((buf, w, h))
        } else {
            None
        }
    }

    pub fn export_preview_dmabuf(&mut self) -> Result<ExportedPreview, PreviewExportError> {
        self.gl.make_current();
        self.preview_ring.export(&self.preview_target)
    }

    pub fn export_program_preview_dmabuf(&mut self) -> Result<ExportedPreview, PreviewExportError> {
        self.gl.make_current();
        self.program_preview_ring
            .export(&self.program_preview_target)
    }

    pub fn read_program_preview(&mut self) -> Option<(Vec<u8>, u32, u32)> {
        self.gl.make_current();
        let w = self.program_preview_target.width;
        let h = self.program_preview_target.height;
        let mut buf = vec![0u8; (w * h * 4) as usize];
        if self.gl.read_target(&self.program_preview_target, &mut buf) {
            Some((buf, w, h))
        } else {
            None
        }
    }
}
