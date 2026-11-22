import io,contextlib,sys,os,json,signal
sys.path.insert(0,os.getcwd())
def alarm(*args):raise TimeoutError()
signal.signal(signal.SIGALRM,alarm)
out=[]
for group in json.load(sys.stdin):
    items=[];scope={}
    with contextlib.redirect_stdout(io.StringIO()):
        exec(group['setup'],scope)
        for expr in group['expr']:
            signal.alarm(2)
            try:items.append(['return',json.loads(json.dumps(eval(expr,scope),sort_keys=True,allow_nan=False))])
            except Exception as exc:items.append(['raise',type(exc).__name__])
            finally:signal.alarm(0)
    out.append(items)
print(json.dumps(out,sort_keys=True))
