from html import escape
from pathlib import Path
import json, subprocess, re

C={'canvas':'#0d0f12','bg':'#111419','panel':'#171b22','raise':'#1b2029','line':'#2a303a','soft':'#202630','fg':'#eef1f7','mid':'#b5bfcd','dim':'#8a97a9','dark':'#090c10','green':'#65e7ab','greenbg':'#112a24','accent':'#bfd8cb','red':'#f99a9d','redbg':'#311b23','yellow':'#ecc283','yellowbg':'#30291e','blue':'#a8c9fe','bluebg':'#1b2a41','purple':'#c0b2ff'}
icons={
'link':'M10 13a4 4 0 0 0 6 0l4-4a4 4 0 0 0-6-6l-2 2M14 11a4 4 0 0 0-6 0l-4 4a4 4 0 0 0 6 6l2-2',
'copy':'M9 8h11a1 1 0 0 1 1 1v12H9z M16 8V3H3v13h6',
'eye':'M2 12s3-6 10-6 10 6 10 6-3 6-10 6-10-6-10-6z M15 12a3 3 0 1 0-6 0 3 3 0 0 0 6 0z',
'people':'M17 21v-2a4 4 0 0 0-4-4H5a4 4 0 0 0-4 4v2 M21 21v-2a4 4 0 0 0-3-4 M13 7a4 4 0 1 0-8 0 4 4 0 0 0 8 0 M18 3a4 4 0 0 1 0 8',
'lock':'M6 10h12v11H6z M8 10V7a4 4 0 0 1 8 0v3 M12 14v3',
'arrow':'M4 12h15 M13 6l6 6-6 6',
'back':'M20 12H5 M11 6l-6 6 6 6',
'down':'M12 3v16 M6 13l6 6 6-6',
'close':'M6 6l12 12 M18 6 6 18',
'chev':'M9 6l6 6-6 6',
'check':'M5 12l4 4L19 6',
'terminal':'M4 5h16v14H4z M7 9l3 3-3 3 M12 15h5',
'code':'M8 6l-6 6 6 6 M16 6l6 6-6 6 M14 3l-4 18',
'folder':'M3 7h7l2 2h9v10H3z',
'git':'M6 3v12a3 3 0 1 0 3 3 M18 6a3 3 0 1 0-3 3v2a7 7 0 0 1-7 7',
'clock':'M21 12a9 9 0 1 0-18 0 9 9 0 0 0 18 0 M12 7v5l3 2',
'wifi':'M3 9a15 15 0 0 1 18 0 M6 13a10 10 0 0 1 12 0 M9 17a5 5 0 0 1 6 0 M12 21h.01',
'retry':'M20 11a8 8 0 1 0-2 6 M20 5v6h-6',
'ban':'M21 12a9 9 0 1 0-18 0 9 9 0 0 0 18 0 M6 6l12 12',
'menu':'M5 12h.01 M12 12h.01 M19 12h.01',
'phone':'M7 3h10a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2 M10 18h4',
'key':'M15 10a4 4 0 1 0-8 0 4 4 0 0 0 8 0 M15 10h7 M19 10v4',
'panel':'M3 4h18v16H3z M9 4v16',
'spark':'M12 2l2 7 8 3-8 2-2 8-2-8-8-2 8-3z'
}

class Art:
 def __init__(self,w,h,desc):
  self.w,self.h=w,h;self.a=[f'<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}" role="group" aria-label="{escape(desc)}">','<defs><linearGradient id="ambient" x2="1" y2="1"><stop stop-color="#172720"/><stop offset=".55" stop-color="#111419"/><stop offset="1" stop-color="#101318"/></linearGradient><linearGradient id="pop" x2="1" y2="1"><stop stop-color="#1d2229"/><stop offset="1" stop-color="#15191f"/></linearGradient></defs>']
 def add(self,s):self.a.append(s)
 def color(self,k):return C.get(k,k)
 def r(self,x,y,w,h,fill='panel',stroke=None,rad=0,op=None):
  self.add(f'<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="{rad}" fill="{self.color(fill)}"'+(f' stroke="{self.color(stroke)}"' if stroke else '')+(f' opacity="{op}"' if op else '')+'/>')
 def l(self,x1,y1,x2,y2,fill='line',dash=None):self.add(f'<path d="M{x1} {y1}L{x2} {y2}" fill="none" stroke="{self.color(fill)}"'+(f' stroke-dasharray="{dash}"' if dash else '')+'/>')
 def circle(self,x,y,r,fill):self.add(f'<circle cx="{x}" cy="{y}" r="{r}" fill="{self.color(fill)}"/>')
 def t(self,x,y,s,size=14,color='fg',weight=400,anchor='start',mono=False,space=None):
  f='DejaVu Sans Mono, monospace' if mono else 'DejaVu Sans, system-ui, sans-serif'
  self.add(f'<text x="{x}" y="{y}" font-family="{f}" font-size="{size}" font-weight="{weight}" text-anchor="{anchor}" fill="{self.color(color)}"'+(f' letter-spacing="{space}"' if space else '')+f'>{escape(s)}</text>')
 def i(self,x,y,name,color='mid',sz=18):
  self.add(f'<g transform="translate({x} {y}) scale({sz/24})"><path d="{icons[name]}" fill="none" stroke="{self.color(color)}" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"/></g>')
 def g(self,**kw):self.add('<g '+ ' '.join(f'{k.replace("_","-")}="{escape(str(v))}"' for k,v in kw.items())+'>')
 def end(self):self.add('</g>')
 def action(self,act,label):self.g(data_action=act,aria_label=label,role='button',tabindex='0',class_='click') # SVG group is keyboard-operable in prototype
 def b(self,x,y,w,h,label,ic=None,kind='outline',act=None):
  if act:self.action(act,label)
  fill,stroke,fg={'outline':('panel','line','fg'),'primary':('accent',None,'dark'),'danger':('redbg','#623143','red'),'plain':('none',None,'mid'),'blue':('blue','blue','#111b2a'),'dim':('soft','line','dim')}[kind]
  self.r(x,y,w,h,fill,stroke,7)
  if ic:
   self.i(x+12,y+(h-16)/2,ic,fg,16)
   self.t(x+36,y+h/2+4,label,12,fg,700)
  else:self.t(x+w/2,y+h/2+4,label,12,fg,700,'middle')
  if act:self.end()
 def chip(self,x,y,w,label,kind='neutral',icon=None):
  fill,c={'neutral':('soft','mid'),'live':('greenbg','green'),'warning':('yellowbg','yellow'),'info':('bluebg','blue'),'danger':('redbg','red')}[kind]
  self.r(x,y,w,24,fill,None,12)
  if icon=='dot': self.circle(x+13,y+12,3,c); o=23
  elif icon:self.i(x+8,y+5,icon,c,14);o=27
  else:o=10
  self.t(x+o,y+16,label,10,c,700)
 def avatar(self,x,y,initials,color='bluebg',fg='blue',r=16):
  self.circle(x,y,r,color)
  self.t(x,y+4,initials,10,fg,700,'middle')
 def brand(self,x,y,tag=None):
  self.r(x,y,33,33,'accent',None,9);self.t(x+16.5,y+22,'ev',16,'dark',800,'middle',mono=True)
  self.t(x+44,y+22,'EV',17,'fg',800)
  if tag:self.l(x+79,y+6,x+79,y+27);self.t(x+91,y+21,tag,12,'mid')
 def section(self,x,y,s):self.t(x,y,s,11,'dim',700,space=1.55)
 def get(self):return '\n'.join(self.a+['</svg>'])

def code(s,x,y,w,title,cmd,lines):
 h=63+22*len(lines)
 s.r(x,y,w,h,'dark','line',9)
 s.i(x+13,y+13,'terminal','dim',15); s.t(x+36,y+25,title,11,'mid',700)
 s.l(x,y+35,x+w,y+35)
 s.t(x+15,y+56,cmd,12,'fg',400,mono=True)
 for i,(line,ink) in enumerate(lines):s.t(x+15,y+78+22*i,line,12,ink,400,mono=True)
 return h

def feed(s,x,y,w,version='live'):
 # One underlying event sequence; no remote/local workspace contents.
 s.l(x+16,y+10,x+16,y+761,'line')
 s.avatar(x+16,y+16,'AV','bluebg','blue');s.t(x+44,y+14,'Avery',13,'fg',700);s.t(x+104,y+14,'10:42:16',11,'dim',mono=True)
 s.t(x+44,y+43,'Find what stalls Markdown preview on large files.',16,'fg')
 s.t(x+44,y+66,'Separate file fetch, parse and first paint. Don’t optimize guesses.',14,'mid')
 s.avatar(x+16,y+113,'ev','greenbg','green');s.t(x+44,y+111,'EV agent',13,'fg',700);s.t(x+121,y+111,'10:42:20',11,'dim',mono=True)
 s.t(x+44,y+138,'I’ll collect stage timestamps against the local workspace first.',14,'mid')
 code(s,x+44,y+157,w-46,'TERMINAL   •   COMPLETED','$ cargo test -p ev-desk --release md_preview -- --nocapture',[
  ('fetch  41 ms     parse  184 ms     first paint  228 ms','mid'),
  ('test result: ok. 21 passed; 0 failed','green')])
 s.r(x+44,y+280,w-46,105,'dark','line',9);s.i(x+58,y+293,'code','dim',15)
 s.t(x+82,y+305,'crates/ev-desk/src/md_preview/adopt.rs',11,'mid',700,mono=True)
 s.l(x+44,y+315,x+w-2,y+315)
 s.r(x+45,y+316,w-48,28,'#271923');s.r(x+45,y+344,w-48,28,'#112722')
 s.t(x+59,y+335,'−    || asked.geometry != geometry',12,'red',mono=True)
 s.t(x+59,y+362,'+    || !asked.geometry.compatible_build(geometry)',12,'green',mono=True)
 s.avatar(x+16,y+423,'ev','greenbg','green');s.t(x+44,y+421,'EV agent',13,'fg',700);s.t(x+121,y+421,'10:42:31',11,'dim',mono=True)
 s.t(x+44,y+449,'A height-only resize discards a usable preview. The patch',14,'fg')
 s.t(x+44,y+473,'keeps the width guard and adopts against the live viewport.',14,'mid')
 s.r(x+44,y+493,w-46,64,'panel','line',9)
 s.i(x+58,y+507,'terminal','green',18);s.t(x+86,y+520,'Verify width, scale, and theme controls',13,'fg',700)
 s.t(x+86,y+540,'ev-desk  /  release  /  focused suite',11,'dim',mono=True)
 s.chip(x+w-104,y+512,88,'Running','live','dot')
 s.g(data_fresh='1',style='display:none')
 s.avatar(x+16,y+596,'ev','greenbg','green')
 s.t(x+44,y+594,'EV agent',13,'fg',700)
 s.t(x+121,y+594,'10:42:48',11,'dim',mono=True)
 s.t(x+44,y+626,'Verification complete. All 21 focused tests passed.',14,'fg')
 s.end()

def head(s,status='live',host=False):
 s.r(0,0,s.w,69,'bg')
 s.l(0,68,s.w,68)
 s.brand(25,18,'Desktop' if host else 'Live collaboration')
 if host:
  s.i(408,25,'folder','dim',17);s.t(435,39,'cirocosta/ev',13,'mid',700)
  s.t(536,39,'/ workspace',12,'dim')
  s.b(s.w-128,16,102,36,'Share','link','primary','host-share')
 else:
  s.chip(s.w-128,22,103,'Read-only','neutral','eye')
 s.r(0,69,s.w,105,'bg')
 s.l(0,173,s.w,173)
 if not host:
  s.i(33,83,'folder','dim',14);s.t(54,95,'cirocosta / ev',11,'mid',700,mono=True)
  s.t(34,130,'Investigate preview latency',26,'fg',700)
  s.t(35,152,'main  ·  ~/src/ev',11,'dim',400,mono=True)
  chip={'live':('Live','live'),'reconnect':('Reconnecting','warning'),'ended':('Share ended','neutral')}[status]
  s.chip(s.w-155,109,121,chip[0],chip[1],'dot')

def panel(s,x,y,w,h,title,kicker=None):
 s.r(x,y,w,h,'panel','line',12)
 s.t(x+17,y+29,title,15,'fg',700)
 if kicker:s.t(x+17,y+50,kicker,11,'dim')

def host():
 s=Art(1380,900,'Host controls for sharing a live EV session')
 s.r(0,0,1380,900,'bg');head(s,host=True)
 s.r(0,69,234,831,'canvas');s.l(233,69,233,900)
 s.section(24,115,'SESSIONS'); s.b(25,134,183,36,'New session','spark','outline')
 s.r(12,192,210,59,'raise','line',8);s.circle(30,216,3,'green')
 s.t(42,219,'Investigate preview',12,'fg',700);s.t(42,235,'cirocosta/ev  ·  now',10,'dim')
 s.t(26,278,'Fix sidebar scroll jump',12,'mid')
 s.t(26,315,'Audit file-list timings',12,'mid')
 s.t(265,114,'Investigate preview latency',24,'fg',700)
 s.t(266,140,'cirocosta/ev / main',12,'dim',mono=True)
 feed(s,284,181,810)
 s.g(data_host_modal='1');s.r(0,69,1380,831,'#080a0d',None,0,.61);s.r(0,0,1380,69,'none')
 s.r(376,110,628,690,'#07090c',None,15,.65)
 s.r(380,104,620,681,'url(#pop)','line',14)
 s.r(404,129,39,39,'greenbg',None,10);s.i(414,139,'link','green',19)
 s.t(457,147,'Share this session',22,'fg',700)
 s.t(457,168,'Investigate preview latency  ·  cirocosta/ev',12,'dim')
 s.action('host-close','Close sharing controls');s.r(950,125,31,31,'soft',None,7);s.i(958,133,'close','mid',16);s.end()
 s.l(380,187,1000,187)
 s.section(406,214,'VIEWER LINK')
 s.g(data_link_status='1');s.chip(847,196,126,'Link active','live','dot');s.end()
 s.t(406,242,'Anyone with the link can watch until it expires.',13,'mid')
 s.r(406,257,407,40,'dark','line',8)
 s.i(419,269,'link','dim',15);s.t(444,282,'https://view.ev.example/s/7H4K2',12,'fg',mono=True)
 s.b(825,257,149,40,'Copy link','copy','primary','copy')
 s.i(407,315,'clock','dim',14);s.t(429,327,'Expires in 30 min',11,'mid')
 s.i(555,315,'eye','dim',14);s.t(577,327,'Read-only access',11,'mid')
 s.t(406,350,'Conversation, tool output, and diffs are visible. No shell or file access.',11,'dim')
 s.l(406,368,974,368)
 s.t(406,395,'Participants',16,'fg',700);s.g(data_count='1');s.chip(519,378,80,'2 watching','neutral');s.end()
 for y,initials,name,sub,act in [(415,'AV','Avery (you)','Host · controls sharing',None),(472,'SM','Sam','Viewing in browser · joined 2m ago','remove-sam'),(529,'RL','Riley','Viewing on iPhone · joined just now','remove-riley')]:
  if act:s.g(data_viewer=act[7:])
  s.avatar(423,y+20,initials,'greenbg' if not act else 'bluebg','green' if not act else 'blue')
  s.t(451,y+18,name,13,'fg',700);s.t(451,y+36,sub,11,'dim')
  if act:s.b(886,y+4,88,30,'Remove',None,'outline',act);s.end()
  else:s.chip(901,y+8,73,'Host','neutral','lock')
  s.l(406,y+48,974,y+48)
 s.r(406,596,568,56,'panel','line',9)
 s.i(421,612,'lock','dim',16);s.t(447,619,'Co-drive',12,'fg',700)
 s.t(447,637,'Not part of this release. Viewers have no write controls.',11,'dim')
 s.chip(893,610,68,'Future','neutral')
 s.l(380,675,1000,675)
 s.b(406,697,153,40,'End sharing','ban','danger','end-confirm')
 s.t(406,760,'Ending the share disconnects all viewers immediately.',11,'dim')
 s.b(871,697,103,40,'Done',None,'outline','host-close');s.end()
 return s

def join():
 s=Art(1380,900,'Browser invite landing: join the read-only live session')
 s.r(0,0,1380,900,'url(#ambient)');s.r(0,0,1380,67,'bg')
 s.l(0,66,1380,66);s.brand(26,17,'Live collaboration')
 s.b(1191,16,166,34,'About this demo','panel','outline','about')
 s.add('<defs><pattern id="dots" width="26" height="26" x="42" y="104" patternUnits="userSpaceOnUse"><circle cx="1" cy="1" r=".63" fill="#27332f"/></pattern></defs>')
 s.r(42,104,351,741,'url(#dots)');s.r(984,104,396,741,'url(#dots)')
 s.r(423,139,534,594,'#07090d',None,18,.46)
 s.r(428,128,524,594,'panel','line',14)
 s.r(459,158,42,42,'greenbg',None,11);s.i(471,170,'link','green',18)
 s.section(459,229,'LIVE SESSION INVITE')
 s.t(459,269,'Investigate preview latency',24,'fg',700)
 s.t(459,297,'Avery invited you to watch an EV coding session.',13,'mid')
 s.r(459,318,462,89,'dark','line',9)
 s.i(474,332,'folder','mid',16);s.t(499,344,'cirocosta/ev',13,'fg',700,mono=True)
 s.g(data_invite_status='1');s.chip(835,326,72,'Live','live','dot');s.end()
 s.i(474,364,'git','dim',16);s.t(499,377,'main  ·  ~/src/ev',12,'dim',mono=True)
 s.i(459,424,'eye','blue',17);s.t(484,438,'Read-only',13,'fg',700)
 s.t(484,461,'Watch the conversation, terminal output, and diffs.',12,'mid')
 s.t(484,481,'No account or installation required.',12,'mid')
 s.b(459,510,462,48,'Watch live','arrow','primary','watch')
 s.b(459,570,462,44,'Open in EV for iPhone','phone','outline','iphone')
 s.i(459,632,'clock','dim',14);s.t(480,644,'Link expires when Avery ends sharing or in 30 min.',11,'dim')
 s.l(459,664,921,664)
 s.t(459,691,'This invite does not grant access to the host’s machine.',11,'dim')
 return s

def live():
 s=Art(1380,900,'Read-only browser viewer with a paused personal scroll position')
 s.r(0,0,1380,900,'bg');head(s)
 s.r(0,174,1054,50,'panel');s.l(0,224,1054,224)
 s.section(34,204,'ACTIVITY')
 s.g(data_follow_text='1');s.chip(120,186,104,'Follow paused','warning');s.end()
 s.t(241,203,'Independent scroll',11,'dim')
 s.b(854,182,174,34,'Follow live','down','outline','follow')
 s.r(978,190,38,17,'soft','line',3);s.t(997,202,'End',9,'mid',700,'middle',mono=True)
 s.add('<defs><clipPath id="feedclip"><rect x="18" y="225" width="1023" height="576"/></clipPath></defs>')
 s.g(clip_path='url(#feedclip)',data_scroll='1',aria_label='Scrollable session activity',tabindex='0')
 s.g(data_rail='1');feed(s,73,252,908);s.end();s.end()
 s.r(1037,228,4,570,'soft',None,2);s.g(data_scrollthumb='1');s.r(1037,314,4,120,'#4d5c66',None,2);s.end()
 s.l(1053,174,1053,900);s.r(1054,174,326,726,'canvas');s.section(1075,207,'SESSION')
 panel(s,1075,224,282,146,'Participants')
 s.avatar(1105,276,'AV','greenbg','green',14);s.t(1128,280,'Avery',12,'fg',700);s.chip(1275,265,61,'Host')
 s.avatar(1105,323,'SM','bluebg','blue',14);s.t(1128,327,'Sam (you)',12,'fg',700);s.chip(1257,312,79,'Viewer')
 panel(s,1075,385,282,181,'Stream')
 s.circle(1095,443,3,'green');s.t(1108,447,'Connected',12,'green',700)
 s.t(1093,473,'Last event',11,'dim');s.g(data_event_id='1');s.t(1337,473,'#0182',11,'mid',400,'end',mono=True);s.end()
 s.t(1093,496,'Host ↔ relay',11,'dim');s.t(1337,496,'38 ms',11,'mid',400,'end',mono=True)
 s.l(1092,511,1341,511)
 s.t(1093,535,'Live session data. Not a screen share.',11,'dim')
 s.b(1075,585,282,38,'Simulate network drop','wifi','outline','recovery')
 s.r(1075,639,282,78,'panel','line',9);s.i(1090,654,'lock','dim',17);s.t(1118,667,'Viewer permissions',12,'fg',700)
 s.t(1092,693,'No prompts, approvals, or tool input.',11,'mid')
 s.r(0,803,1054,97,'bg');s.l(0,803,1054,803)
 s.r(33,823,994,51,'panel','line',9);s.i(49,840,'eye','dim',17)
 s.t(77,854,'Read-only session',12,'fg',700)
 s.t(208,854,'The host controls prompts, approvals, and terminal input.',11,'dim')
 s.b(828,833,184,31,'Jump to latest','down','outline','follow')
 return s

def recovery():
 s=Art(1380,900,'Two distinct browser states: reconnecting and share ended')
 s.r(0,0,1380,900,'bg');s.brand(27,22,'Live collaboration');s.l(0,77,1380,77)
 s.section(34,117,'CONNECTION LIFECYCLE')
 s.t(34,154,'Keep the reader oriented',28,'fg',700)
 s.t(34,179,'A temporary disconnect preserves place. An ended share cannot reconnect.',13,'mid')
 for x,k in [(34,'reconnect'),(710,'ended')]:
  w=636;y=207
  s.g(data_recovery=k);s.r(x,y,w,632,'canvas','line',13)
  s.r(x,y,w,104,'panel',None,12)
  s.section(x+22,y+27,'01 / TEMPORARY' if k=='reconnect' else '02 / FINAL')
  s.t(x+22,y+59,'Investigate preview latency',20,'fg',700)
  s.t(x+22,y+81,'cirocosta/ev  ·  main',11,'dim',mono=True)
  if k=='reconnect':
   s.chip(x+w-149,y+43,127,'Reconnecting','warning','dot')
   s.r(x+18,y+124,w-36,105,'yellowbg','#594932',10)
   s.i(x+34,y+141,'wifi','yellow',19);s.t(x+63,y+155,'Connection interrupted',15,'yellow',700)
   s.t(x+63,y+179,'Showing what you’ve already received. Your place is kept.',11,'mid')
   s.t(x+63,y+205,'Retrying in 3s  ·  resume after #0182',11,'yellow',400,mono=True)
   s.b(x+w-133,y+188,99,30,'Retry now',None,'outline','retry')
   s.i(x+24,y+254,'clock','dim',15);s.t(x+50,y+266,'LAST RECEIVED  ·  EVENT #0182',10,'dim',700,space=1)
   s.r(x+18,y+283,w-36,137,'dark','line',9)
   s.avatar(x+43,y+310,'ev','greenbg','green',12)
   s.t(x+64,y+314,'EV agent',12,'fg',700);s.t(x+135,y+314,'10:42:31',10,'dim',mono=True)
   s.t(x+33,y+343,'A height-only resize discards a usable preview.',12,'mid')
   s.l(x+33,y+359,x+w-33,y+359)
   s.i(x+34,y+375,'terminal','dim',17);s.t(x+59,y+389,'Verify width, scale, and theme controls',12,'mid',700)
   s.chip(x+w-129,y+372,94,'Last known','neutral')
   s.r(x+18,y+535,w-36,54,'panel','line',8);s.i(x+33,y+552,'down','dim',16)
   s.t(x+56,y+565,'Follow paused until the stream catches up.',11,'mid')
  else:
   s.chip(x+w-149,y+43,127,'Share ended','neutral','ban')
   s.circle(x+w/2,y+218,25,'soft');s.i(x+w/2-11,y+207,'lock','mid',22)
   s.t(x+w/2,y+274,'This share has ended',23,'fg',700,'middle')
   s.t(x+w/2,y+304,'Avery ended sharing at 10:43.',13,'mid',400,'middle')
   s.t(x+w/2,y+328,'Ask Avery for a new link to watch again.',12,'dim',400,'middle')
   s.b(x+w/2-77,y+354,154,39,'Leave viewer','arrow','outline','leave')
   s.r(x+18,y+535,w-36,54,'panel','line',8);s.i(x+32,y+552,'ban','dim',16)
   s.t(x+56,y+565,'The transcript is cleared when access ends.',11,'mid')
  s.end()
 return s

def mobile():
 s=Art(1260,900,'iPhone handoff: browser invite on the left and native read-only viewer on the right')
 s.r(0,0,1260,900,'url(#ambient)')
 s.brand(29,21,'Live collaboration');s.l(0,73,1260,73)
 s.section(124,111,'01 / OPEN AN INVITE');s.section(746,111,'02 / WATCH IN EV')
 def shell(x):
  s.r(x+4,143,404,719,'#070a0b',None,43,.8);s.r(x,135,400,720,'#242932','#3c444f',43)
  s.r(x+9,144,382,702,'bg',None,36)
  s.r(x+145,152,110,24,'dark',None,12);s.t(x+34,171,'9:41',13,'fg',700)
  s.i(x+311,157,'wifi','fg',15);s.r(x+333,161,22,10,'none','fg',3);s.r(x+336,164,15,4,'fg',None,1)
  s.r(x+142,831,116,4,'mid',None,2)
 left,right=105,726;shell(left);shell(right)
 x=left
 s.r(x+26,192,348,36,'soft','line',12);s.i(x+69,203,'lock','mid',14);s.t(x+200,214,'view.ev.example',12,'fg',700,'middle')
 s.r(x+23,249,354,434,'panel','line',14)
 s.r(x+40,267,35,35,'greenbg',None,9);s.i(x+49,276,'link','green',17)
 s.section(x+40,328,'LIVE SESSION INVITE')
 s.t(x+40,355,'Investigate preview latency',18,'fg',700)
 s.t(x+40,380,'Avery invited you to watch.',12,'mid')
 s.r(x+40,400,320,62,'dark','line',8);s.i(x+52,414,'folder','dim',15);s.t(x+76,426,'cirocosta/ev',11,'fg',700,mono=True)
 s.t(x+76,447,'main  ·  ~/src/ev',10,'dim',mono=True)
 s.chip(x+277,416,66,'Live','live','dot')
 s.b(x+40,484,320,44,'Open in EV','phone','blue','mobile-app')
 s.b(x+40,540,320,43,'Continue in browser','arrow','outline','watch')
 s.i(x+41,602,'eye','dim',16);s.t(x+64,615,'Read-only. No account required for web.',11,'mid')
 s.t(x+41,644,'The same invite works in either view.',11,'dim')
 s.t(x+200,730,'If EV isn’t installed, stay in Safari.',11,'dim',400,'middle')
 s.i(599,459,'arrow','green',30);s.t(614,511,'Same scope',11,'mid',700,'middle')
 s.t(614,530,'Same session',11,'dim',400,'middle')
 x=right
 s.action('mobile-back','Back to browser invitation');s.i(x+26,202,'back','blue',18);s.t(x+51,216,'Shared sessions',12,'blue',700);s.end()
 s.chip(x+272,196,98,'Read-only','neutral','eye')
 s.t(x+28,254,'Investigate preview',22,'fg',700);s.t(x+28,282,'latency',22,'fg',700)
 s.t(x+29,309,'cirocosta/ev  ·  main',11,'dim',mono=True)
 s.g(data_native_state='1');s.chip(x+249,265,115,'Live','live','dot');s.end()
 s.l(x+20,328,x+380,328)
 s.avatar(x+45,358,'AV','bluebg','blue',14);s.t(x+68,359,'Avery',12,'fg',700);s.t(x+120,359,'10:42:16',10,'dim',mono=True)
 s.t(x+68,382,'Find what stalls Markdown preview',12,'mid')
 s.t(x+68,402,'on large files.',12,'mid')
 s.avatar(x+45,438,'ev','greenbg','green',14);s.t(x+68,442,'EV agent',12,'fg',700);s.t(x+136,442,'10:42:31',10,'dim',mono=True)
 s.t(x+68,465,'The width stayed the same. Reuse',12,'mid');s.t(x+68,485,'the compatible build.',12,'mid')
 s.r(x+30,509,340,76,'dark','line',8);s.i(x+42,522,'terminal','green',16);s.t(x+65,535,'Focused suite',11,'fg',700)
 s.t(x+43,562,'21 passed  ·  release',12,'green',mono=True)
 s.b(x+30,604,340,36,'Follow live','down','blue','mobile-follow')
 s.r(x+30,671,340,105,'panel','line',12);s.i(x+43,686,'lock','dim',17)
 s.t(x+70,699,'Co-drive',13,'fg',700);s.chip(x+285,682,67,'Future')
 s.t(x+43,726,'This session is view-only. Prompting,',11,'mid')
 s.t(x+43,746,'approvals, and tool input stay with the host.',11,'mid')
 s.t(x+200,804,'Synthetic session  ·  native UI concept',10,'dim',400,'middle')
 return s

SCENES={'host':('01-host-sharing','Host · Share',host),'join':('02-browser-join','Browser · Join',join),'live':('03-live-view','Browser · Live',live),'recovery':('04-reconnect-and-ended','Reconnect / end',recovery),'iphone':('05-iphone-handoff','iPhone · Handoff',mobile)}
ART={k:s().get().replace('class-="click"','class="click"') for k,(_,_,s) in SCENES.items()}
out=Path('screenshots');out.mkdir(exist_ok=True)
for k,(name,_,_) in SCENES.items():
 (out/(name+'.svg')).write_text(ART[k])
 if '--png' in __import__('sys').argv:
  p=subprocess.run(['inkscape',str(out/(name+'.svg')),'--export-type=png','--export-filename='+str(out/(name+'.png'))],capture_output=True,text=True)
  if p.returncode: raise RuntimeError(p.stderr)
  try:
   from PIL import Image
  except ImportError: continue
  png=out/(name+'.png')
  with Image.open(png) as raw:
   rgb=raw.convert("RGB")
  # The whole canvas is opaque. Indexed export keeps review attachments light.
  rgb.quantize(colors=256,method=Image.Quantize.MEDIANCUT,dither=Image.Dither.NONE).save(png,optimize=True)
print('Rendered',len(ART),'scene exports')
template=Path("template.html").read_text()
template=template.replace("__ART__",json.dumps(ART).replace("</script","<\\/script"))
template=template.replace("__LABELS__",json.dumps({k:v[1] for k,v in SCENES.items()}))
Path("index.html").write_text(template)
