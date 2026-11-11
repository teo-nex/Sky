"""Operator-pinned image metadata for the macOS container transport."""
import json,re
FIELDS={'schema','experiment','image','image_id','architecture','os','image_env','image_config','rootfs','uid','gid','allowed_workspace_root'}
def validate_profile(p):
    if not isinstance(p,dict) or set(p)!=FIELDS or p['schema']!=2 or p['experiment']!='sky-closed-beta':raise ValueError('Exact beta image profile schema 2 required')
    if not re.fullmatch(r'sha256:[0-9a-f]{64}',p['image_id']) or p['image']!=p['image_id']:raise ValueError('Exact local content-addressed image ID required')
    if p['architecture'] not in ('amd64','arm64') or p['os']!='linux':raise ValueError('linux/amd64 or linux/arm64 image required')
    if any(type(p[k]) is not int or not 1<=p[k]<2**31 for k in ('uid','gid')):raise ValueError('Nonroot UID/GID required')
    config=p['image_config'];env=p['image_env'];fs=p['rootfs']
    if not isinstance(config,dict) or config.get('Volumes') or config.get('Env')!=env:raise ValueError('Pinned volume-free image config required')
    if not isinstance(env,list) or not all(isinstance(x,str) and '=' in x and '\0' not in x for x in env) or len(set(x.split('=',1)[0] for x in env))!=len(env):raise ValueError('Exact image environment required')
    if not isinstance(fs,dict) or fs.get('Type')!='layers' or not fs.get('Layers') or not all(re.fullmatch(r'sha256:[0-9a-f]{64}',x) for x in fs['Layers']):raise ValueError('Pinned image filesystem layers required')
def make_profile(image,workspace):
    p={'schema':2,'experiment':'sky-closed-beta','image':image['Id'],'image_id':image['Id'],'architecture':image['Architecture'],'os':image['Os'],'image_env':image['Config']['Env'],'image_config':image['Config'],'rootfs':image['RootFS'],'uid':1000,'gid':1000,'allowed_workspace_root':str(workspace)}
    validate_profile(p);return p
def matches_image(p,image):
    validate_profile(p)
    image=dict(image)
    if re.fullmatch('[a-f0-9]{64}',image.get('Id','')):image['Id']='sha256:'+image['Id']
    return all(image.get(k)==p[v] for k,v in [('Id','image_id'),('Architecture','architecture'),('Os','os'),('Config','image_config'),('RootFS','rootfs')])
