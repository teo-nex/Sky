import os,sys
if os.name == "nt":
    from oci_windows import *
elif sys.platform == "darwin":
    from oci_macos import *
else:
    from oci_linux import *
