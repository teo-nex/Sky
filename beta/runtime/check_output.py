"""Retain captured check logs; bound only their presentation to the worker."""
import hashlib,json,os

def present(output, capture_limited, root):
    data=output.encode('utf-8')
    path=root/'CHECK-OUTPUT.txt'
    with path.open('xb') as stream:
        os.chmod(path,0o600);stream.write(data)
    digest=hashlib.sha256(data).hexdigest()
    excerpt=len(output)>8000
    meta={'bytes':len(data),'sha256':digest,'complete_capture':not capture_limited,
          'display_excerpt':excerpt,'file':path.name}
    with (root/'CHECK-OUTPUT.json').open('x') as stream:json.dump(meta,stream)
    if excerpt:
        output=('[Sky check log excerpt; full captured log: CHECK-OUTPUT.txt; '
                'bytes='+str(len(data))+'; sha256='+digest+']\n'+output[:1500]
                +'\n[... display excerpt ...]\n'+output[-5000:])
    # A real capture limit must still fail verification. Presentation does not
    # change the child exit status, timeout, scope or cleanup requirements.
    return output,bool(capture_limited)
