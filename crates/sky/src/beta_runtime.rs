// SPDX-License-Identifier: MPL-2.0
// Relocatable operator-owned beta deployment. Model work never has this directory in scope.
use std::path::PathBuf;
use crate::native_fs::Root;
pub struct Runtime { pub base: PathBuf, pub python: PathBuf, pub helper: PathBuf }
impl Runtime {
    pub fn open() -> Result<Self,String> {
        let exe=std::env::current_exe().map_err(|_| "BETA_EXECUTABLE_PATH")?;
        let mut base=exe.parent().and_then(|p|p.parent()).ok_or("BETA_INSTALL_PATH")?.to_path_buf();
        #[cfg(target_os="windows")]
        { let s=base.to_str().ok_or("BETA_INSTALL_PATH")?; if let Some(v)=s.strip_prefix(r"\\?\") {base=PathBuf::from(v);} }
        let root=Root::open(&base.join("runtime"))?;
        let value=root.read("python.path",4096)?.ok_or("BETA_NOT_CONFIGURED_RUN_SETUP")?;
        let text=std::str::from_utf8(&value.bytes).map_err(|_|"BETA_PYTHON_PATH")?.trim();
        let python=PathBuf::from(text);
        if !python.is_absolute() || !python.is_file() {return Err("BETA_PYTHON_MISSING_RUN_SETUP".into());}
        let r=Self{helper:base.join("runtime/sky_oci_command.py"),base,python}; r.verify()?; Ok(r)
    }
    pub fn verify(&self) -> Result<(),String> {
        let root=Root::open(&self.base.join("runtime"))?;
        #[cfg(target_os="windows")] root.verify_private_acl()?;
        for (name,digest) in PINS {
            let value=root.read(name,4194304)?.ok_or("BETA_RUNTIME_MISSING")?;
            if value.sha256!=*digest {return Err(format!("BETA_RUNTIME_PIN_MISMATCH:{name}"));}
        }
        Ok(())
    }
}
const PINS:&[(&str,&str)]=&[
    ("check_output.py","66a202dccac3777cc2216f94ef0b416af18b649492b1f378fcab474fec2274df"),
    ("check_runner.py","d4125a43062d9be1555445f2f8347be4b50083dbcf9872b1bb2099110d9dfba2"),
    ("general_project.py","8cf47a6307736205b1cc9e5cfb5bd274db4ce80e723e0e9c8e4633efad76a93b"),
    ("helper_linux.py","0a16304c2f09d00bb3909a97df838459a15d41115208a70fbcda631b951ebb1e"),
    ("helper_windows.py","a20d60edb4abff0d5dc1beedacd3b91e27ca68729ab15c7a1df77eeb00f52195"),
    ("image_profile.py","3316c668aa69ac5b0111bcd2be83b44312adf6d57df566c7e513682c913eacbd"),
    ("image_profile_macos.py","a8985489821fda4a51619f451cb85b565e80011a5d82d5bcac45ab6aafde6a9e"),
    ("macos_engine.py","7e87f400c8b1bfbb52531d3104162d99e2b2271f38c70a9f07c6caaafd35e7e0"),
    ("oci_environment.py","e3920acb1237bc7812a795ce479f7289147e1b21daf27898aaa398f52b0e8a13"),
    ("oci_linux.py","a7b646f629d9bd80f0ccd14da42b5ac54f6d94f2c52d12bd77a43429fb931bbd"),
    ("oci_macos.py","2afb4155c4fb8c2c9dbbd8dda6c147f07408937fc03e26799e60931e500e4947"),
    ("oci_windows.py","850736b269a7e6381bca5e05a4593a699d4264430c05f46716665ba7859f892f"),
    ("sky_oci_command.py","7e6ab2f6595c4577a49f1f27e4e16288f54ccb77fb9a53c06888e5aaa0fcf0cf"),
    ("stdio_bridge.py","1cccfad625a713bd6c060b0eadb1f224917fff9433851caa5af72e1d934f7465"),
];
