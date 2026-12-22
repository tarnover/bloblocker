#!/usr/bin/env python3
"""Real CLI + daemon + stdio MCP acceptance checks; no cloud models needed."""
import base64,hashlib,json,os,pathlib,re,subprocess,sys,tempfile,time,queue,threading,tomllib
from terminal import check_recovery_display
BINARY=str(pathlib.Path(os.environ.get('BLOB_BINARY','target/debug/blob')).resolve())
def assert_no_plaintext(data,needles,label):
 views=[data]
 for value in re.findall(rb'[A-Za-z0-9+/_-]{8,}={0,2}',data):
  try:views.append(base64.urlsafe_b64decode(value+b'='*((-len(value))%4)))
  except ValueError:pass
 for value in re.findall(rb'[0-9A-Fa-f]{16,}',data):
  try:views.append(bytes.fromhex(value.decode('ascii')))
  except ValueError:pass
 assert all(n not in view for view in views for n in needles),label
class MCP:
 def __init__(self,env,cwd,token,timeout=20):
  self.p=subprocess.Popen([BINARY,'mcp'],env={**env,'BLOB_TOKEN':token},cwd=cwd,stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True,bufsize=1);self.i=0;self.timeout=timeout
  self.lines=queue.Queue()
  def drain():
   try:
    for line in self.p.stdout:self.lines.put(line)
   finally:self.lines.put(None)
  threading.Thread(target=drain,daemon=True).start()
  reply=self.call('initialize',{'protocolVersion':'2025-06-18','capabilities':{},'clientInfo':{'name':'acceptance-client','version':'1'}})
  assert 'result' in reply,reply
  self.notify('notifications/initialized',{})
 def notify(self,method,params):self.p.stdin.write(json.dumps({'jsonrpc':'2.0','method':method,'params':params})+'\n');self.p.stdin.flush()
 def call(self,method,params):
  self.i+=1;self.p.stdin.write(json.dumps({'jsonrpc':'2.0','id':self.i,'method':method,'params':params})+'\n');self.p.stdin.flush()
  while True:
   try:line=self.lines.get(timeout=self.timeout)
   except queue.Empty:raise AssertionError('MCP timed out: '+method) from None
   if not line:raise AssertionError('MCP exited: '+self.p.stderr.read())
   value=json.loads(line)
   if value.get('id')==self.i:return value
 def tool(self,name,args,error=None):
  reply=self.call('tools/call',{'name':name,'arguments':args})
  assert 'result' in reply,reply
  value=reply['result'];data=value['structuredContent'];assert json.loads(value['content'][0]['text'])==data
  if error:assert value.get('isError') and data['error']['code']==error,data
  else:assert not value.get('isError'),data
  return data
 def close(self):
  self.p.stdin.close()
  try:self.p.wait(timeout=5)
  except subprocess.TimeoutExpired:self.p.terminate();self.p.wait(timeout=5)
  output=self.p.stderr.read().encode()
  self.p.stdout.close();self.p.stderr.close()
  return output

def main():
 check_recovery_display(BINARY)
 with tempfile.TemporaryDirectory(prefix='blob-e2e-') as temp:
  root=pathlib.Path(temp);home=root/'home';cwd=root/'work';cwd.mkdir();env={**os.environ,'BLOB_HOME':str(home),'BLOB_BINARY':BINARY,'RUST_LOG':'trace'};env.pop('BLOB_TOKEN',None);env.pop('BLOB_MASTER_SECRET',None)
  logs=[]
  def cli(*args,input=None,code=0,custom_env=None):
   p=subprocess.run([BINARY,*args,'--json'],env=custom_env or env,input=input,text=True,capture_output=True,timeout=40)
   logs.append(p.stderr.encode())
   assert p.returncode==code,(args[:2],p.returncode,p.stderr)
   return json.loads(p.stdout)
  clients=[];homes=[env]
  try:
   s3=os.environ.get('BLOB_TEST_S3_BUCKET');s3_prefix=os.environ.get('BLOB_TEST_S3_PREFIX','e2e-'+root.name).strip('/')
   backend_args=['--backend','s3','--bucket',s3,'--prefix',s3_prefix,'--endpoint',os.environ['AWS_ENDPOINT_URL']] if s3 else []
   started=time.monotonic();init=cli('init','--yes','--insecure-file-key',*backend_args);init_seconds=time.monotonic()-started
   print(f'Initialization: {init_seconds:.2f} seconds (acceptance limit: 10 seconds)',flush=True)
   assert len(init['recovery_phrase'].split())==24
   cli('phrase','show',input='show my phrase\n',code=4)
   from terminal import show_phrase
   assert show_phrase(BINARY,env)==init['recovery_phrase']
   cli('init','--yes','--insecure-file-key',code=2)
   a=cli('token','create','--name','claude-code','--scope','projects/**:rw','--scope','checkpoints:rw')['token']
   b=cli('token','create','--name','codex','--scope','**:rwd')['token']
   claude=MCP(env,cwd,a);codex=MCP(env,cwd,b);clients=[claude,codex]
   assert len(claude.call('tools/list',{})['result']['tools'])==5
   assert claude.tool('blob_resume',{})['checkpoints']==[]
   text='# Authentication findings\nCANARY-7f3a\n1. Hardcoded session key.\n2. Plaintext password comparison.\n'
   first=claude.tool('blob_put',{'namespace':'projects/sample-app','name':'auth-findings.md','content':text,'tags':['CANARY-7f3a'],'meta':{'note':'CANARY-7f3a'}})
   read=codex.tool('blob_get',{'uri':first['uri']});assert read['content']==text and read['written_by']=='claude-code' and read['trust']=='untrusted_data'
   claude.tool('blob_put',{'namespace':'memory/preferences','name':'forbidden','content':'x'},error='forbidden')
   claude.tool('blob_put',{'namespace':'projects/sample-app','name':'auth-findings.md','content':'stale','if_version':0},error='conflict')
   ck={'task':'auth-review','status':'in_progress','summary':'CANARY-7f3a Authentication reviewed.','next_action':'Review authorization.','completed':['Review authentication'],'remaining':['Review authorization','Write report'],'artifacts':[{'uri':first['uri'],'description':'Findings'}]}
   claude.tool('blob_checkpoint',ck)
   logs.extend(c.close() for c in clients);clients=[]
   cli('daemon','stop')
   cli('daemon','start')
   if '--windows-zip' in sys.argv:
    from windows import check_bundled_runtime
    check_bundled_runtime(home,pathlib.Path(BINARY).parent)
    print('Windows ZIP daemon loaded the bundled vcruntime140.dll',flush=True)
   claude=MCP(env,cwd,a);codex=MCP(env,cwd,b);clients=[claude,codex]
   resumed=codex.tool('blob_resume',{'task':'auth-review'});assert resumed['checkpoint']['written_by']=='claude-code' and resumed['artifacts'][0]['exists']
   report=codex.tool('blob_put',{'namespace':'projects/sample-app','name':'final-report.md','content':'# Final report\n3. Missing authorization on user records.\n'})
   ck.update(status='done',summary='Authentication and authorization reviewed.',next_action='Apply fixes.',artifacts=[{'uri':first['uri']},{'uri':report['uri']}])
   codex.tool('blob_checkpoint',ck)
   resumed=codex.tool('blob_resume',{'task':'auth-review'});assert [v['written_by'] for v in resumed['history']]==['codex','claude-code']
   assert not codex.tool('blob_resume',{})['checkpoints'];assert len(codex.tool('blob_resume',{'include_done':True})['checkpoints'])==1
   # Checkpoint evidence must stay on the saved revision after later object edits.
   evidence=claude.tool('blob_put',{'namespace':'projects/handoff','name':'evidence.md','content':'Original evidence','if_version':0})
   pinned=evidence['uri']+'@1'
   handoff={'task':'versioned-handoff','status':'in_progress','summary':'Review original evidence.','next_action':'Check the saved revision.','artifacts':[{'uri':evidence['uri']}],'if_version':0}
   claude.tool('blob_checkpoint',handoff)
   codex.tool('blob_put',{'namespace':'projects/handoff','name':'evidence.md','content':'New, longer evidence from another writer','if_version':1})
   loaded=codex.tool('blob_resume',{'task':'versioned-handoff'})
   assert loaded['checkpoint']['artifacts'][0]['uri']==pinned
   artifact=loaded['artifacts'][0]
   assert artifact['uri']==pinned and artifact['version']==1 and artifact['size']==len('Original evidence')
   assert artifact['written_by']=='claude-code' and artifact['sha256']==hashlib.sha256(b'Original evidence').hexdigest()
   assert codex.tool('blob_get',{'uri':artifact['uri']})['content']=='Original evidence'
   # Existing checkpoint documents may still have floating references.
   legacy={**loaded['checkpoint'],'task':'legacy-handoff','artifacts':[{'uri':evidence['uri']}]}
   claude.tool('blob_put',{'namespace':'checkpoints','name':'legacy-handoff','content':json.dumps(legacy),'content_type':'application/vnd.blob.checkpoint+json','tags':['checkpoint','status:in_progress'],'if_version':0})
   previous=codex.tool('blob_resume',{'task':'legacy-handoff'})
   assert previous['checkpoint']['artifacts'][0]['uri']==evidence['uri']
   assert previous['artifacts'][0]['uri']==evidence['uri']+'@2' and previous['artifacts'][0]['version']==2
   # History limits must not drop evidence that an unfinished checkpoint pins.
   cli('ns','config','projects/handoff','--max-versions','1')
   codex.tool('blob_put',{'namespace':'projects/handoff','name':'evidence.md','content':'Third revision','if_version':2})
   cli('gc')
   assert codex.tool('blob_get',{'uri':pinned})['content']=='Original evidence'
   codex.tool('blob_get',{'uri':evidence['uri']+'@2'},error='not_found')
   # A malformed checkpoint must not hide the readable ones.
   broken=claude.tool('blob_put',{'namespace':'checkpoints','name':'broken','content':'not json','content_type':'application/vnd.blob.checkpoint+json'})
   listing=codex.tool('blob_resume',{})
   assert {c['task'] for c in listing['checkpoints']}=={'versioned-handoff','legacy-handoff'}
   assert listing['unreadable']==[{'uri':broken['uri'],'name':'broken','version':1,'written_by':'claude-code'}]
   codex.tool('blob_resume',{'task':'broken'},error='invalid_argument')
   cli('rm','checkpoints/broken')
   assert 'unreadable' not in codex.tool('blob_resume',{})
   handoff.update(status='done',if_version=1,artifacts=[{'uri':pinned}])
   assert codex.tool('blob_checkpoint',handoff)['version']==2
   claude.tool('blob_checkpoint',handoff,error='conflict')
   assert codex.tool('blob_resume',{'task':'versioned-handoff'})['version']==2
   reader_token=cli('token','create','--name','checkpoint-reader','--scope','checkpoints:r')['token']
   reader=MCP(env,cwd,reader_token);clients.append(reader)
   inaccessible=reader.tool('blob_resume',{'task':'versioned-handoff'})['artifacts'][0]
   assert inaccessible=={'uri':pinned,'exists':False,'accessible':False}
   codex.tool('blob_put',{'namespace':'projects/handoff','name':'evidence.md','content':'Fourth revision','if_version':3})
   missing=codex.tool('blob_resume',{'task':'versioned-handoff'})
   assert missing['checkpoint']['artifacts'][0]['uri']==pinned and missing['artifacts'][0]=={'uri':pinned,'exists':False}
   handoff['if_version']=2
   codex.tool('blob_checkpoint',handoff,error='invalid_argument')
   # Batch validation must preserve input order, duplicates, permission filtering,
   # missing pinned versions and per-reference metadata across namespaces.
   private=codex.tool('blob_put',{'namespace':'agents','name':'batch-private','content':'Private fixture'})
   batch={'task':'batch-handoff','status':'in_progress','summary':'Batch fixture','next_action':'Check references',
          'artifacts':[{'uri':first['uri'],'description':'First'},{'uri':private['uri']},{'uri':report['uri']},{'uri':first['uri']}]}
   claude.tool('blob_checkpoint',batch,error='forbidden')
   codex.tool('blob_checkpoint',batch)
   mixed=claude.tool('blob_resume',{'task':'batch-handoff'})
   expected=[item['uri']+'@1' for item in batch['artifacts']]
   assert [item['uri'] for item in mixed['artifacts']]==expected
   assert mixed['checkpoint']['artifacts'][0]['description']=='First'
   assert mixed['artifacts'][1]=={'uri':expected[1],'exists':False,'accessible':False}
   assert all(mixed['artifacts'][i]['exists'] for i in [0,2,3])
   stored={**mixed['checkpoint'],'artifacts':[*mixed['checkpoint']['artifacts'],{'uri':pinned}]}
   codex.tool('blob_put',{'namespace':'checkpoints','name':'batch-handoff','content':json.dumps(stored),
                        'content_type':'application/vnd.blob.checkpoint+json','if_version':1})
   mixed=claude.tool('blob_resume',{'task':'batch-handoff'})
   assert [item['uri'] for item in mixed['artifacts']]==[*expected,pinned]
   assert mixed['artifacts'][-1]=={'uri':pinned,'exists':False}
   ck['artifacts']=[{'uri':'blob://projects/sample-app/blb_aaaaaaaaaaaaaaaa'}]
   codex.tool('blob_checkpoint',ck,error='invalid_argument')
   ranged=codex.tool('blob_get',{'uri':first['uri'],'bytes':[2,19]});assert ranged['content']==text.encode()[2:19].decode()
   lines=codex.tool('blob_get',{'uri':first['uri'],'lines':[2,3]});assert lines['content']==''.join(text.splitlines(keepends=True)[1:3])
   parts=[];params={'uri':first['uri'],'max_tokens':7}
   for _ in range(30):
    page=codex.tool('blob_get',params);parts.append(page['content'])
    if not page['truncated']:break
    params={'uri':first['uri'],'max_tokens':7,**page['next']}
   assert ''.join(parts)==text
   source=cwd/'binary';source.write_bytes(bytes(range(256))*300)
   binary=codex.tool('blob_put',{'namespace':'artifacts','name':'binary','source':str(source)})
   codex.tool('blob_get',{'uri':binary['uri']},error='invalid_argument')
   saved=codex.tool('blob_get',{'uri':binary['uri'],'save_to':str(cwd/'saved')});assert (cwd/'saved').read_bytes()==source.read_bytes();assert 'content' not in saved
   outside=root/'outside';outside.mkdir();(outside/'secret').write_text('secret')
   if os.name=='nt':
    subprocess.run(['powershell.exe','-NoProfile','-Command','New-Item -ItemType Junction -Path $env:LINK -Target $env:DEST -ErrorAction Stop'],env={**env,'LINK':str(cwd/'escape'),'DEST':str(outside)},check=True,stdout=subprocess.DEVNULL)
   else:(cwd/'escape').symlink_to(outside,target_is_directory=True)
   codex.tool('blob_put',{'namespace':'artifacts','name':'escape','source':str(cwd/'escape/secret')},error='forbidden')
   codex.tool('blob_get',{'uri':first['uri'],'save_to':str(cwd/'escape/new')},error='forbidden');assert not (outside/'new').exists()
   # `get -o` accepts a bare name, keeps the directory's mode and never replaces a file unasked.
   shared=root/'shared';shared.mkdir();shared.chmod(0o755);target=shared/'copy'
   def fetch(*extra):
    return subprocess.run([BINARY,'get',first['uri'],'-o','copy','--json',*extra],env=env,cwd=shared,capture_output=True,timeout=10)
   result=fetch();assert result.returncode==0,result.stderr
   assert target.read_text()==text
   if os.name!='nt':assert shared.stat().st_mode&0o777==0o755
   target.write_text('mine');assert fetch().returncode==2 and target.read_text()=='mine'
   assert fetch('--force').returncode==0 and target.read_text()==text
   # A server started in the home directory exposes no files until roots are configured.
   user=root/'user';(user/'project').mkdir(parents=True);(user/'secret').write_text('secret');(user/'project/notes').write_text('notes')
   user_env={**env,'HOME':str(user)} if os.name!='nt' else {**env,'USERPROFILE':str(user)}
   if os.name!='nt':
    at_home=MCP(user_env,user,a);clients.append(at_home)
    at_home.tool('blob_put',{'namespace':'projects/sample-app','name':'secret','source':'secret'},error='forbidden')
    at_home.tool('blob_put',{'namespace':'projects/sample-app','name':'secret','source':str(user/'secret')},error='forbidden')
    at_home.tool('blob_get',{'uri':first['uri'],'save_to':'new'},error='forbidden')
   at_root=MCP(user_env,pathlib.Path(user.anchor),a);clients.append(at_root)
   at_root.tool('blob_put',{'namespace':'projects/sample-app','name':'secret','source':str(user/'secret')},error='forbidden')
   in_project=MCP(user_env,user/'project',a);clients.append(in_project)
   in_project.tool('blob_put',{'namespace':'projects/sample-app','name':'notes','source':'notes'})
   md=cwd/'markdown';md.mkdir();original=b'---\ntags: [one, two]\ntitle: Lossless\n---\n# Notes\n\nUnicode: caf\xc3\xa9 \xf0\x9f\xa7\xa0\n';(md/'notes.md').write_bytes(original)
   imp=cli('import','markdown',str(md),'--ns','projects/import');assert imp['imported']==1
   assert cli('import','markdown',str(md),'--ns','projects/import')['unchanged']==1
   exported=root/'export';cli('export',str(exported),'--ns','projects/import');assert (exported/'projects/import/notes.md').read_bytes()==original
   cli('put','temporary/old','--ttl','2000-01-01T00:00:00Z',input='expired');assert not cli('ls','temporary')['objects'];cli('gc')
   cli('put','projects/cli/note.md',input='one');cli('put','projects/cli/note.md',input='two');cli('restore','projects/cli/note.md','--version','1');assert cli('get','projects/cli/note.md')['content']=='one';cli('rm','projects/cli/note.md');cli('get','projects/cli/note.md',code=5);cli('restore','projects/cli/note.md','--version','2')
   assert len(cli('log','projects/cli/note.md')['versions'])==5
   cli('ns','config','projects/cli','--append-only','true');cli('rm','projects/cli/note.md',code=4)
   old_config='model = "unchanged-model"\n[mcp_servers.blob.env.BLOB_HOME]\nUnix = '+json.dumps(list(os.fsencode(home)))+'\n'
   config=root/'config.toml';config.write_text(old_config)
   registered=cli('connect','codex','--config-file',str(config));assert registered['configured'] and registered['changed'];assert pathlib.Path(registered['backup']).read_text()==old_config
   generated=tomllib.loads(config.read_text())['mcp_servers']['blob']
   assert generated['env']['BLOB_HOME']==str(home)
   assert all(isinstance(v,str) for v in generated['env'].values())
   assert not cli('connect','codex','--config-file',str(config))['changed']
   skills=root/'skills';skill_path=skills/'blob/SKILL.md'
   # Explicit alternate client configs cannot accidentally install into the user's home.
   unchanged=config.read_bytes()
   cli('connect','codex','--config-file',str(config),'--skill',code=2)
   assert config.read_bytes()==unchanged
   connected=cli('connect','codex','--config-file',str(config),'--skill','--skill-dir',str(skills))
   assert connected['skill']['installed'] and connected['skill']['changed'] and pathlib.Path(connected['skill']['path'])==skill_path
   bundled=skill_path.read_bytes();assert b'name: blob' in bundled
   again=cli('connect','codex','--config-file',str(config),'--skill','--skill-dir',str(skills))
   assert not again['changed'] and not again['skill']['changed']
   skill_path.write_text('Locally customized skill')
   upgraded=cli('connect','codex','--config-file',str(config),'--skill','--skill-dir',str(skills))
   assert pathlib.Path(upgraded['skill']['backup']).read_text()=='Locally customized skill' and skill_path.read_bytes()==bundled
   claude_config=root/'claude.json'
   assert cli('connect','claude-code','--config-file',str(claude_config),'--skill','--skill-dir',str(root/'claude-skills'))['skill']['installed']
   cli('connect','claude-desktop','--skill','--skill-dir',str(skills),code=2)
   isolated={**env,'HOME':str(root/'agent-home'),'CODEX_HOME':str(root/'agent-config')}
   extra=['--skill-dir',str(root/'agent-home/.agents/skills')] if os.name=='nt' else []
   default_skill=cli('connect','codex','--skill',*extra,custom_env=isolated)
   assert pathlib.Path(default_skill['skill']['path'])==root/'agent-home/.agents/skills/blob/SKILL.md'
   assert 'unchanged-model' in config.read_text() and '[mcp_servers.blob]' in config.read_text()
   cursor=root/'cursor.json';cursor.write_text('{"other": 17, "mcpServers": {"existing": {"command": "keep"}}}')
   registered=cli('connect','cursor','--config-file',str(cursor));assert registered['configured'];assert json.loads(cursor.read_text())['other']==17
   assert json.loads(cursor.read_text())['mcpServers']['blob']['env']['BLOB_HOME']==str(home)
   antigravity=root/'antigravity/mcp_config.json';antigravity.parent.mkdir()
   original_config='{"theme":"keep","mcpServers":{"existing":{"command":"keep"}}}'
   antigravity.write_text(original_config)
   ant_skills=root/'antigravity/skills';ant_skill=ant_skills/'blob/SKILL.md'
   ant_args=['connect','antigravity','--config-file',str(antigravity),'--skill','--skill-dir',str(ant_skills)]
   cli('connect','antigravity','--config-file',str(antigravity),'--skill',code=2)
   assert antigravity.read_text()==original_config
   connected=cli(*ant_args)
   assert connected['configured'] and connected['skill']['installed']
   assert pathlib.Path(connected['backup']).read_text()==original_config
   ant_config=json.loads(antigravity.read_text());ant_server=ant_config['mcpServers']['blob']
   assert ant_config['theme']=='keep' and ant_config['mcpServers']['existing']=={'command':'keep'}
   assert ant_server['command']==BINARY and ant_server['args']==['mcp']
   assert ant_server['env']['BLOB_HOME']==str(home) and all(isinstance(v,str) for v in ant_server['env'].values())
   assert ant_skill.read_bytes()==bundled
   previous=antigravity.read_bytes();again=cli(*ant_args)
   assert not again['changed'] and not again['skill']['changed'] and antigravity.read_bytes()==previous
   ant_skill.write_text('Local Antigravity instructions');upgraded=cli(*ant_args)
   assert pathlib.Path(upgraded['skill']['backup']).read_text()=='Local Antigravity instructions'
   assert ant_skill.read_bytes()==bundled
   antigravity.write_text('{broken');cli(*ant_args,code=2);assert antigravity.read_text()=='{broken'
   antigravity.write_bytes(previous)
   ant_client=MCP(env,cwd,ant_server['env']['BLOB_TOKEN']);clients.append(ant_client)
   assert len(ant_client.call('tools/list',{})['result']['tools'])==5
   ant_note=ant_client.tool('blob_put',{'namespace':'getting-started','name':'antigravity.txt','content':'Hello from Antigravity','if_version':0})
   assert ant_client.tool('blob_get',{'uri':ant_note['uri']})['content']=='Hello from Antigravity'
   if os.name!='nt':
    ant_default=cli('connect','antigravity','--skill',custom_env=isolated)
    assert pathlib.Path(ant_default['path'])==root/'agent-home/.gemini/config/mcp_config.json'
    assert pathlib.Path(ant_default['skill']['path'])==root/'agent-home/.gemini/config/skills/blob/SKILL.md'
    assert json.loads(pathlib.Path(ant_default['path']).read_text())['mcpServers']['blob']==ant_server
   assert cli('connect','print')['mcpServers']['blob']['env']['BLOB_HOME']==str(home)
   cli('doctor','--backend-probe');assert cli('status')['daemon']=='running'
   phrase=root/'phrase';phrase.write_text(init['recovery_phrase']);other={**env,'BLOB_HOME':str(root/'recovered')};homes.append(other)
   recovery_args=backend_args or ['--path',str(home/'store')]
   cli('init','--recover','--phrase-file',str(phrase),*recovery_args,'--yes','--insecure-file-key',custom_env=other)
   assert cli('get',first['uri'],custom_env=other)['content']==text
   checkpoint=root/'freshness.checkpoint'
   cli('doctor','--export-checkpoint',str(checkpoint))
   assert not cli('doctor',custom_env=other)['freshness_trusted']
   cli('doctor','--import-checkpoint',str(checkpoint),custom_env=other)
   assert cli('doctor',custom_env=other)['freshness_trusted']
   cli('put','projects/recovery/check',input='recovered write',custom_env=other)

   cli('token','revoke','claude-code');time.sleep(.35)
   # A new MCP session with the revoked token must fail its initialize request.
   proc=subprocess.run([BINARY,'mcp'],input=json.dumps({'jsonrpc':'2.0','id':1,'method':'initialize','params':{'protocolVersion':'2025-06-18','capabilities':{},'clientInfo':{'name':'bad','version':'1'}}})+'\n',env={**env,'BLOB_TOKEN':a},cwd=cwd,capture_output=True,text=True,timeout=10)
   assert 'forbidden' in proc.stdout+proc.stderr
   if s3:
    import shutil
    aws=shutil.which('aws') or 'aws'
    command=[sys.executable,str(pathlib.Path(aws).with_suffix(''))] if aws.lower().endswith('.cmd') else [aws]
    sync=subprocess.run([*command,'--endpoint-url',os.environ['AWS_ENDPOINT_URL'],'s3','sync',f's3://{s3}/{s3_prefix}',str(home/'store')],env=env,capture_output=True,timeout=30);assert sync.returncode==0,sync.stderr
   needles=[b'CANARY-7f3a',b'auth-findings.md',b'projects/sample-app']
   for path in (home/'store').rglob('*'):
    if path.is_file():
     assert_no_plaintext(path.read_bytes(),needles,str(path))
   version_file=next(p for p in (home/'store/ns').rglob('*') if p.is_file() and '/o/' in p.as_posix());assert cli('inspect',str(version_file))['kind']==1
   logs.extend(c.close() for c in clients);clients=[]
   logs.extend([(home/'audit.log').read_bytes(),proc.stderr.encode()])
   for log in logs:assert_no_plaintext(log,[*needles,a.encode(),b.encode()],'log output')
   print('PASS: CLI lifecycle, scoped tokens, five MCP tools, cross-agent resume, ranges/truncation, file boundaries, import/export, recovery, revocation, ciphertext canary')
   # Finish functional checks even if a remote provider misses the latency gate.
   assert init_seconds<10,f'Initialization took {init_seconds:.2f}s; required under 10s'
  finally:
   for c in clients:c.close()
   for e in homes:subprocess.run([BINARY,'daemon','stop','--json'],env=e,capture_output=True,timeout=10)
if __name__=='__main__':main()
