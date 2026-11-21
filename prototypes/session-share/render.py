from pathlib import Path
from PIL import Image, ImageDraw, ImageFont
from functools import lru_cache

HERE=Path(__file__).resolve().parent
OUT=HERE/'images'
OUT.mkdir(exist_ok=True)
FONTS=HERE.parents[1]/'crates/ev-fonts/fonts'
S=2
D=dict(bg='#1b1a19',side='#161514',raised='#242321',text='#e8e6e1',second='#a6a299',faint='#7a766f',line='#2f2d2a',edge='#3d3b37',fill='#292826',select='#32312f',blue='#8ab4f8',red='#ee8f86',amber='#dca55c',on='#1b1a19',diffadd='#263029',diffremove='#302524')
L=dict(bg='#f7f6f2',side='#efeee9',raised='#ffffff',text='#2a2926',second='#5c5952',faint='#837f78',line='#e2dfd8',edge='#d6d2c9',fill='#ebeae6',select='#e2e1dc',blue='#3567ad',red='#b8433a',amber='#975f17',on='#f7f6f2',diffadd='#e4ede1',diffremove='#f1e4df')
TITLE='Keep Markdown preview responsive'

@lru_cache
def font(size,weight,mono):
    w = {400:'Regular',500:'Medium',600:'SemiBold'}[weight]
    return ImageFont.truetype(str(FONTS/f"IBMPlex{'Mono' if mono else 'Sans'}-{w}.ttf"),size*S)

class Screen:
    def __init__(self,w,h,p=D):
        self.w,self.h,self.p=w,h,p
        self.im=Image.new('RGB',(w*S,h*S),p['bg'])
        self.d=ImageDraw.Draw(self.im)
    def rgba(self,key): return self.p.get(key,key)
    def rect(self,x,y,w,h,paint,r=0,stroke=None):
        b=(x*S,y*S,(x+w)*S-1,(y+h)*S-1)
        fill=self.rgba(paint); edge=self.rgba(stroke) if stroke else None
        if r: self.d.rounded_rectangle(b,r*S,fill,edge,S)
        else: self.d.rectangle(b,fill,edge,S)
    def line(self,x,y,u,v,paint='line',width=1):
        self.d.line((x*S,y*S,u*S,v*S),fill=self.rgba(paint),width=width*S)
    def text(self,x,y,msg,size=14,paint='text',weight=400,mono=False,anchor='lt'):
        self.d.text((x*S,y*S),msg,font=font(size,weight,mono),fill=self.rgba(paint),anchor=anchor)
    def width(self,msg,size=14,weight=400,mono=False):
        return font(size,weight,mono).getlength(msg)/S
    def wrap(self,x,y,msg,maxw,size=14,paint='text',weight=400,step=None):
        step=step or {11:14,12:16,13:18,14:22,15:20,20:28}[size]; line=''
        for word in msg.split():
            test=f'{line} {word}' if line else word
            if self.width(test,size,weight)>maxw and line:
                self.text(x,y,line,size,paint,weight)
                line=word; y+=step
            else: line=test
        if line: self.text(x,y,line,size,paint,weight)
        return y+step
    def dot(self,x,y,paint='second'):
        self.d.ellipse((x*S,y*S,(x+6)*S-1,(y+6)*S-1),fill=self.rgba(paint))
    def icon(self,x,y,name,paint='second'):
        paths={
          'back': [[(10,3),(5,8),(10,13)],[(5,8),(15,8)]],
          'forward':[[(8,3),(13,8),(8,13)],[(3,8),(13,8)]],
          'chevron':[[(4,6),(8,10),(12,6)]],
          'right':[[(6,4),(10,8),(6,12)]],
          'plus':[[(8,4),(8,12)],[(4,8),(12,8)]],
          'close':[[(5,5),(11,11)],[(5,11),(11,5)]],
          'sidebar':[[(3,3),(14,3),(14,13),(3,13),(3,3)],[(7,3),(7,13)]],
          'notify':[[(3,11),(5,9),(5,6),(7,3),(10,3),(12,6),(12,9),(14,11),(3,11)],[(7,13),(10,13)]],
          'copy':[[(4,4),(11,4),(11,11),(4,11),(4,4)],[(11,6),(13,6),(13,13),(6,13),(6,11)]],
          'link':[[(6,9),(10,5),(13,5),(14,7),(10,11)],[(10,8),(6,12),(3,12),(2,10),(6,6)]],
          'terminal':[[(3,4),(7,8),(3,12)],[(8,12),(13,12)]],
          'arrowdown':[[(8,3),(8,13)],[(4,9),(8,13),(12,9)]],
          'ellipsis':[[(3,8),(4,8)],[(8,8),(9,8)],[(13,8),(14,8)]],
        }
        for segment in paths[name]:
            self.d.line([((x+a)*S,(y+b)*S) for a,b in segment],fill=self.rgba(paint),width=round(1.25*S),joint='curve')
    def button(self,x,y,label,style='ink',icon=None):
        width=max(28,round(self.width(label,13,500))+16+(19 if icon else 0))
        if style=='ink':
            self.rect(x,y,width,28,'text',6); color='on'
        elif style=='secondary':
            self.rect(x,y,width,28,'select',6); color='text'
        elif style=='danger':
            color='red'
        else:
            color='text'
        if icon: self.icon(x+7,y+6,icon,color)
        self.text(x+8+(19 if icon else 0),y+8,label,13,color,500)
        return width
    def save(self,name):
        self.im.resize((self.w,self.h),Image.Resampling.LANCZOS).save(OUT/f'{name}.webp',format='WEBP',quality=88)
    def put(self,other,x,y):
        self.im.paste(other.im,(x*S,y*S))

def turn(c,x,y,w,no,time,label='Prompt'):
    c.icon(x-3,y-2,'chevron','faint')
    c.text(x+17,y,f'Turn {no}',12,'second',500)
    time_x=x+64
    c.text(time_x,y,time,12,'faint')
    c.line(time_x+48,y+5,x+w-66,y+5)
    c.text(x+w,y,label,12,'second',anchor='rt')

def prompt(c,x,y,w,msg):
    needs_two=c.width(msg)>w-24
    height=62 if needs_two else 40
    c.rect(x,y,w,height,'fill',8)
    c.wrap(x+12,y+11,msg,w-24)
    return height

def tools(c,x,y,w,n=1):
    c.icon(x+4,y-1,'right','second')
    c.text(x+24,y,'Ran command' if n==1 else f'{n} commands',13)
    a=24+round(c.width('Ran command' if n==1 else f'{n} commands',13))+10
    c.text(x+a,y+1,'cargo test -p ev-desk md_preview',12,'second',mono=True)
    c.text(x+w-6,y+1,'0.8s',12,'faint',mono=True,anchor='rt')

def diff(c,x,y,w,mobile=False):
    c.rect(x,y,w,109,'fill',6)
    c.text(x+10,y+10,'src/md_preview/adopt.rs' if mobile else 'crates/ev-desk/src/md_preview/adopt.rs',12,'second',mono=True)
    if not mobile:
        c.icon(x+w-56,y+5,'copy','second'); c.text(x+w-36,y+10,'Copy',12,'second')
    c.line(x,y+28,x+w,y+28)
    c.rect(x+1,y+49,w-2,21,'diffremove')
    c.rect(x+1,y+70,w-2,21,'diffadd')
    col=11
    c.text(x+col,y+35,'  if view.revision == result.revision {',12,'text',mono=True)
    c.text(x+col,y+54,'-     adopt(result, geometry);',12,'red',mono=True)
    c.text(x+col,y+75,'+     adopt(result, build_key);',12,'text',mono=True)
    c.text(x+col,y+96,'  }',12,'text',mono=True)

def webbar(c,shared=True,right='Live'):
    c.rect(0,0,c.w,36,'bg')
    c.line(0,35,c.w,35)
    if shared:
        c.text(16,12,TITLE,13,'text',500)
        c.text(c.w-80,13,right,12,'second',anchor='rt')
        if right=='Live': c.dot(c.w-113,15)
        c.text(c.w-16,13,'Read only',12,'second',anchor='rt')
    else:
        c.text(17,12,'EV',13,'text',600)

def background_feed(c,x,y,w):
    turn(c,x,y,w,14,'10:42')
    h=prompt(c,x,y+24,min(w,620),'Can we stop rebuilding the Markdown preview when only the window height changes?')
    ty=y+24+h+18
    tools(c,x,ty,w)
    ay=ty+33
    c.wrap(x+12,ay,'Yes. A height-only resize can keep the parsed document. We still need to invalidate on width, scale, or theme.',w-24)
    dy=ay+55
    diff(c,x+12,dy,w-24)
    c.text(x+12,dy+124,'Worked for 8.5s',12,'second')
    yy=dy+155
    turn(c,x,yy,w,15,'10:43')
    prompt(c,x,yy+25,min(w,610),'Add a regression test for Preview and Split, please.')
    c.icon(x+8,yy+77,'right','second')
    c.text(x+28,yy+78,'Running tests',13,'second')

# 01: Native Desktop with its real shell layout and one proposed popup.
c=Screen(1120,700)
c.rect(0,35,272,c.h-35,'side'); c.line(272,34,272,700)
c.line(272,34,1120,34)
c.icon(82,10,'back'); c.icon(115,10,'forward'); c.text(151,12,'Home',13,'second')
c.icon(210,10,'sidebar'); c.icon(241,10,'notify')
c.rect(280,4,228,28,'select',6); c.dot(289,15,'second'); c.text(302,12,'Markdown preview',13)
c.icon(473,10,'close','second'); c.icon(1090,10,'plus','second')
c.text(16,45,'Sessions',13,'text',600); c.icon(166,42,'plus'); c.text(184,45,'New',13)
c.text(226,45,'More',13)
c.rect(8,68,256,28,'side',6,'edge')
c.d.ellipse((17*S,75*S,27*S,85*S),outline=D['second'],width=S); c.line(26,84,30,88,'second')
c.text(40,77,'Search sessions',13,'second')
c.text(16,109,'All machines',13); c.icon(95,105,'chevron')
c.text(126,109,'All projects',13); c.icon(198,105,'chevron')
c.rect(8,136,256,48,'select',6)
c.text(16,147,'Markdown preview',13); c.text(16,166,'ev · main',11,'second'); c.text(254,149,'2m',11,'second',anchor='rt')
c.text(16,197,'Review file preview cache',13); c.text(16,215,'ev · main',11,'second')
c.text(16,679,'Archive',12,'second')
background_feed(c,324,87,735)
c.rect(324,642,735,44,'raised',12,'edge')
c.text(337,658,'Send a message, or / for commands',14,'second')
# Proposed share affordance in existing tab chrome plus a native-style popup.
c.rect(440,6,28,24,'fill',6); c.icon(446,10,'link','text')
x,y,w=440,38,327
c.rect(x+3,y+5,w,179,'#131210',9)
c.rect(x,y,w,179,'raised',8,'line')
c.text(x+12,y+12,'Share session',15,'text',600)
c.text(x+12,y+37,'Anyone with the link can watch.',13,'second')
c.rect(x+12,y+60,219,28,'bg',6,'edge')
c.text(x+20,y+69,'ev.example/s/preview',12,'text',mono=True)
c.button(x+239,y+60,'Copy link')
c.text(x+13,y+104,'2 viewers',12,'second',500)
c.text(x+w-13,y+104,'Maya, Jules',12,'second',anchor='rt')
c.line(x+8,y+130,x+w-8,y+130)
c.button(x+4,y+137,'End sharing','danger')
c.save('01-host-sharing')

# 02: Small link-open surface, where the only useful action is joining.
c=Screen(770,490,L); webbar(c,False)
x=217
c.text(x,136,TITLE,20,'text',600)
c.text(x,168,'Maya shared one EV session with you.',14,'second')
c.text(x,201,'ev  /  main',12,'second',mono=True)
c.button(x,235,'Watch session')
c.text(x,278,'Read only. No account required.',13,'second')
c.save('02-browser-join')

# 03: A single browser feed, no redundant app dashboard.
c=Screen(960,656,D); webbar(c)
background_feed(c,145,76,670)
x=694
c.rect(x,598,121,28,'raised',6,'edge')
c.icon(x+6,604,'arrowdown','second')
c.text(x+25,606,'Jump to latest',13)
c.save('03-live-view')

# 04: State comparison uses the same feed positions rather than two dashboards.
def interrupted():
    q=Screen(522,470,D); webbar(q,True,'Offline')
    q.line(0,67,q.w,67)
    q.dot(16,50,'amber'); q.text(30,48,'Connection lost. Showing received activity.',12,'second')
    q.button(443,38,'Retry','ghost')
    x=25; w=472; y=103
    turn(q,x,y,w,14,'10:42')
    h=prompt(q,x,y+23,w,'Can we stop rebuilding the Markdown preview when only the window height changes?')
    q.wrap(x+12,y+23+h+18,'A height-only resize can keep the parsed document.',w-24)
    diff(q,x+12,y+23+h+52,w-24)
    q.text(x+12,378,'Follow paused',12,'second')
    return q
def ended():
    q=Screen(522,470,D); webbar(q,True,'Ended')
    x=96
    q.text(x,179,'Sharing ended',20,'text',600)
    q.text(x,211,'Maya ended access to this session.',14,'second')
    q.button(x,246,'Back to invite','secondary')
    return q
c=Screen(1084,522,D); c.rect(0,0,c.w,c.h,'side')
c.text(12,12,'Reconnect',13,'second',500)
c.text(550,12,'Ended',13,'second',500)
c.put(interrupted(),12,38);c.put(ended(),550,38)
c.rect(534,38,1,470,'line');c.rect(1072,38,1,470,'line')
c.save('04-reconnect-and-ended')

# 05: Two honest iOS viewports, no ornamental phone frame.
def phone_shell(c,inapp=False):
    c.rect(0,0,c.w,45,'bg')
    c.text(23,17,'9:41',13,'text',600)
    for n,h in enumerate([4,6,8,11]): c.rect(c.w-86+4*n,27-h,3,h,'text',1)
    c.rect(c.w-56,16,25,12,'text',4)
    c.rect(c.w-54,18,21,8,'bg',3)
    c.rect(c.w-52,20,16,4,'text',2)
    c.rect(c.w-31,20,2,4,'text',1)
    c.rect(c.w/2-59,c.h-13,118,4,'text',2)
    if inapp:
        c.icon(14,54,'back','blue'); c.text(35,56,'Sessions',13,'blue')
        c.text(c.w-17,57,'Read only',12,'second',anchor='rt'); c.line(0,75,c.w,75)
    else:
        c.rect(15,50,c.w-30,29,'fill',8)
        c.text(c.w/2,58,'ev.example',13,'second',500,anchor='mt')    
def iphone_join():
    q=Screen(366,580,L); phone_shell(q)
    q.text(20,110,'EV',13,'text',600)
    next_y=q.wrap(20,157,TITLE,326,20,'text',600)+5
    q.text(20,next_y,'Maya shared one EV session with you.',14,'second')
    q.text(20,next_y+29,'ev  /  main',12,'second',mono=True)
    watch=q.button(20,next_y+61,'Watch in Safari')
    q.button(28+watch,next_y+61,'Open in EV','secondary')
    q.text(20,next_y+105,'Read only. No account required.',13,'second')
    return q
def iphone_app():
    q=Screen(366,580,L); phone_shell(q,True)
    q.text(16,96,TITLE,18,'text',600)
    q.dot(16,126,'second');q.text(28,124,'Live',12,'second')
    q.text(62,124,'ev  /  main',12,'second',mono=True)
    turn(q,16,163,334,14,'10:42')
    h=prompt(q,16,186,334,'Can we stop rebuilding the Markdown preview when only the window height changes?')
    q.icon(20,265,'right','second')
    q.text(39,265,'Ran command',13)
    q.text(39+round(q.width('Ran command',13))+10,265,'cargo test md_preview',12,'second',mono=True)
    q.wrap(22,296,'A height-only resize can keep the parsed document.',324)
    diff(q,16,352,334,True)
    q.text(22,482,'Worked for 8.5s',12,'second')
    return q
c=Screen(782,634,L); c.rect(0,0,c.w,c.h,'side')
c.text(13,12,'Safari link',13,'second',500)
c.text(401,12,'EV on iPhone',13,'second',500)
c.put(iphone_join(),13,38); c.put(iphone_app(),401,38)
c.save('05-iphone-handoff')
