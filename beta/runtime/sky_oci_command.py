from pathlib import Path
import os, sys
sys.path.insert(0,str(Path(__file__).resolve().parent))
if os.name == "nt":
    from helper_windows import main
else:
    from helper_linux import main
if __name__ == "__main__": main()
