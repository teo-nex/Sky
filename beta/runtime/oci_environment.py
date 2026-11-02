import os
if os.name == "nt":
    from oci_windows import *
else:
    from oci_linux import *
