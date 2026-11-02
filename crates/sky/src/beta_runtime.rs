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
    ("general_project.py","8c836d4548a7fefd6961a9864e2338072e1f5b274873e46cbb8b6abf5d9a4dbe"),
    ("helper_linux.py","6c49da46bacbb0c716bf69fb63806351dca552443b4d51be5cca871722e02adb"),
    ("helper_windows.py","27c73d4fe187a85a786b81e417d036ecbe187987067670d3830734f0a6f37908"),
    ("oci_environment.py","87ceb4f0322b45730951e493dcbf9402c3c66a0e9530fd23c527560cd9f281fa"),
    ("oci_linux.py","a0865ccce7929dfc3730af9c0e4a557f537b5e8115874d9acf0efe9270c0fccf"),
    ("oci_windows.py","4c734113484d3fde87f043df311423952783f916b2e988c8da3c8cd064ade197"),
    ("sky_oci_command.py","7e6ab2f6595c4577a49f1f27e4e16288f54ccb77fb9a53c06888e5aaa0fcf0cf"),
    ("stdio_bridge.py","1cccfad625a713bd6c060b0eadb1f224917fff9433851caa5af72e1d934f7465"),
];
