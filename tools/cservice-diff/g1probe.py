import sys,time,os
sys.path.insert(0,'/Users/erik/Code/rustworld/tools/cservice-diff')
import diff, seedgen
svc=sys.argv[1]; tag='gp'+str(int(time.time())%1000)
log=os.path.expanduser('~/.config/ircu3/irc-up-cs/logs/socket.log')
mark=len(open(log,errors='replace').read().splitlines())
def names(c,ch):
    m=c.mark(); c.send(f"NAMES {ch}"); time.sleep(1.5)
    return [l for _,l in c.since(m) if ' 353 ' in l]
obs=diff.Client(tag+'o','io1',34000); m=diff.Client(tag+'m','im1',34001); t=diff.Client(tag+'t','it1',34002)
ch='#set-strict'
t0=int(time.time()); obs.send('JOIN '+ch); time.sleep(2)
print('creation ~',t0)
m.send(f"PRIVMSG {diff.TARGET[svc]} :LOGIN set_e500 {seedgen.password_of('set_e500')}"); time.sleep(32)
m.send(f"PRIVMSG {svc} :JOIN {ch}"); time.sleep(3)
print('after JOIN obs:',names(obs,ch)); t.send('JOIN '+ch); time.sleep(2); print('after JOIN third:',names(t,ch))
m.send(f"PRIVMSG {svc} :SET {ch} STRICTOP ON"); time.sleep(3)
print('after SET obs:',names(obs,ch)); print('after SET third:',names(t,ch))
print([l for _,l in obs.since(0) if 'MODE' in l])
m.send(f"PRIVMSG {svc} :SET {ch} STRICTOP OFF"); time.sleep(2); m.send(f"PRIVMSG {svc} :PART {ch}"); time.sleep(2)
for c in (obs,m,t): c.quit()
new=open(log,errors='replace').read().splitlines()[mark:]
print('\n'.join(l for l in new if ch in l))
