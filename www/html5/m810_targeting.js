import {visualPosition} from './combat_state.js';
import {resourceSequence} from './battle_effects.js';
import {selectionMode} from './m6_control_contract.js';
import {OUT_OF_RANGE_MAX, RANGE_EDGE_MARGIN, clampToRange, outOfRangePreference} from './m87_out_of_range.js';

/** Line skills whose data fields disagree with the server hit test
 * (server/*_actions.py). length: the server always travels this far, whatever
 * the aim. aim: the path follows the aim point up to this cap. width: the band
 * a tank edge must touch, 2*(hit radius-36); 48 is the plain point arrow. */
const LINE_HITS={
  303401:{length:480},310201:{length:384},312201:{width:36},313301:{length:720},314201:{length:360},
  317401:{length:552},318301:{length:528},320301:{width:48},321201:{width:74},363401:{width:48},
  327301:{length:960},329201:{length:10000,width:96},329301:{width:72},335401:{width:24},
  338101:{length:264},340401:{width:96},341301:{width:78},342201:{width:48},342301:{width:120},
  344201:{length:600},819021:{width:48},
  346201:{width:48},348201:{length:360},348401:{width:72},349401:{width:48},351201:{length:432,width:24},
  362301:{length:840},451301:{length:480},
  371201:{width:48},374301:{width:228},377201:{length:480},378201:{aim:408,width:48},379301:{width:48},
  384301:{width:48},385201:{width:48},386301:{width:192},387201:{aim:192,width:48},391201:{width:24},
  391401:{width:120},
};

function lineShape(skill,type,range,radius,param,distance,from,heading) {
  const sized=type===3?param>0&&radius>0:param>0;
  // A sized arrow is a projectile path: the server flies it the full
  // iFlyRange, which can exceed iSelectRange (Transformer R 720 vs 600).
  const followAim=length=>Math.min(length,Math.max(165,distance));
  let length=type===3?(sized?Number(skill.iFlyRange)||radius:followAim(range)):sized?radius:range;
  let width=sized?param:48;
  const fix=LINE_HITS[Number(skill.nId)];
  if(fix?.length)length=fix.length;
  if(fix?.aim)length=followAim(fix.aim);
  if(fix?.width)width=fix.width;
  // select_arrow is 48x165 at scale 1; select_rect is 70x225.
  const rect=type!==3&&param>0;
  return {kind:'asset',asset:rect?'select_rect':'select_arrow',x:from.x,y:from.y,rotation:heading+Math.PI/2,
    scaleX:width/(rect?70:48),scaleY:length/(rect?225:165)};
}

/** SelfTank.showSkillRange; ranges are presentation metadata, never hit tests. */
export function nativeSkillPreview(skill,from,to) {
  if(!skill||!(Number(skill.iRange)>0)||!from||!to)return null;
  const type=Number(skill.iSRangeType)||0,target=Number(skill.iSType),radius=Number(skill.iSelectRange)||0;
  const param=Number(skill.iSRangeParam)||0,range=Number(skill.iRange)+(type===2?36:0);
  const dx=to.x-from.x,dy=to.y-from.y,distance=Math.hypot(dx,dy),heading=Math.atan2(dy,dx);
  const result={from,to,range,maxRing:distance>range,shape:null,heading};
  // A target skill picks the tank nearest the aim within iSelectRange+36
  // (BattleInput.pickTarget); the caller adds the picked tank.
  if(target===3){result.shape={kind:'target',radius:radius+36};return result;}
  if(![0,1,10,11].includes(target))return result;
  if(type===0&&target===0)result.shape={kind:'circle',radius};
  // A point skill lands its iSelectRange area on the aimed point. Skills
  // without iRangeLimit (Tư Mã Ý E, Doraemon Space, Magneto E, ...) do too:
  // the server clamps or rejects a point past iRange, and normal cast clamps
  // the aim before this preview (Transformer E/Space, grenades, traps).
  else if(type===0&&target===1&&radius>0)
    result.shape={kind:'circle',radius,x:to.x-from.x,y:to.y-from.y};
  else if(type===1||type===3||type===5)result.shape=lineShape(skill,type,range,radius,param,distance,from,heading);
  else if(type===2)result.shape={kind:'sector',radius,angle:param,rotation:heading-Math.PI/2};
  else if(type===6)result.shape={kind:'asset',asset:'select_vertical_dir',x:to.x,y:to.y,
    rotation:heading-Math.PI/2,scaleX:param/215,scaleY:1};
  return result;
}

/** A circle in the style of the select_arrow sprite: bright cyan edge over a
 * soft fill. The turning ring and ticks keep the area readable on any ground. */
function drawSkillCircle(c,x,y,radius,now) {
  if(!(radius>0))return;
  const turn=(now/4000)%1*Math.PI*2,full=Math.PI*2;
  c.save();c.translate(x,y);
  const fill=c.createRadialGradient(0,0,0,0,0,radius);
  fill.addColorStop(0,'rgba(2,240,255,.06)');fill.addColorStop(.7,'rgba(2,240,255,.16)');fill.addColorStop(1,'rgba(2,240,255,.34)');
  c.fillStyle=fill;c.beginPath();c.arc(0,0,radius,0,full);c.fill();
  c.shadowColor='rgba(2,240,255,.9)';c.shadowBlur=8;
  c.strokeStyle='rgba(10,218,238,.95)';c.lineWidth=2.5;c.beginPath();c.arc(0,0,radius,0,full);c.stroke();
  c.shadowBlur=0;
  // Inner dashed ring turns slowly so the area reads as "aiming", not a static decal.
  c.strokeStyle='rgba(2,240,255,.55)';c.lineWidth=1.5;c.setLineDash([radius*.12,radius*.08]);c.lineDashOffset=-turn*radius;
  c.beginPath();c.arc(0,0,radius*.68,0,full);c.stroke();c.setLineDash([]);
  // Four ticks on the edge, pointing at the centre, turning the other way.
  c.strokeStyle='rgba(220,255,255,.9)';c.lineWidth=2;c.beginPath();
  for(let i=0;i<4;i++){const a=-turn+i*Math.PI/2,cos=Math.cos(a),sin=Math.sin(a);
    c.moveTo(cos*radius*.86,sin*radius*.86);c.lineTo(cos*radius*1.04,sin*radius*1.04);}
  c.stroke();
  // Centre mark: where the skill lands.
  const mark=Math.min(10,radius*.12);
  c.strokeStyle='rgba(220,255,255,.85)';c.lineWidth=1.5;c.beginPath();
  c.moveTo(-mark,0);c.lineTo(mark,0);c.moveTo(0,-mark);c.lineTo(0,mark);c.stroke();
  c.fillStyle='rgba(2,240,255,.9)';c.beginPath();c.arc(0,0,2,0,full);c.fill();
  c.restore();
}

/** The cast range around the tank while a circle is placed. Kept quieter than
 * the area itself; it lights up when the aim reaches the edge, which is where
 * "max range" stops the circle. */
function drawRangeRing(c,range,atEdge,now) {
  if(!(range>0))return;
  const full=Math.PI*2;
  c.save();
  c.fillStyle='rgba(2,240,255,.05)';c.beginPath();c.arc(0,0,range,0,full);c.fill();
  c.shadowColor='rgba(2,240,255,.8)';c.shadowBlur=atEdge?8:4;
  c.strokeStyle=atEdge?'rgba(10,218,238,.95)':'rgba(2,240,255,.75)';c.lineWidth=atEdge?2.5:2;
  c.setLineDash([18,10]);c.lineDashOffset=-(now/4000)%1*28;
  c.beginPath();c.arc(0,0,range,0,full);c.stroke();
  c.restore();
}

/** The small pick circle at the cursor, and a lock ring on the tank that a
 * target skill will hit. The lock ring is red when that tank is out of range. */
function drawTargetPick(c,aim,radius,target,outOfRange,now) {
  const full=Math.PI*2,turn=(now/3000)%1*full;
  c.save();
  c.strokeStyle='rgba(2,240,255,.7)';c.lineWidth=1.5;c.setLineDash([6,5]);c.lineDashOffset=-turn*6;
  c.beginPath();c.arc(aim.x,aim.y,radius,0,full);c.stroke();c.setLineDash([]);
  if(target){
    const color=outOfRange?'rgba(255,40,40,.95)':'rgba(10,218,238,.95)',ring=48;
    c.translate(target.x,target.y);
    c.fillStyle=outOfRange?'rgba(255,40,40,.12)':'rgba(2,240,255,.14)';c.beginPath();c.arc(0,0,ring,0,full);c.fill();
    c.shadowColor=color;c.shadowBlur=8;c.strokeStyle=color;c.lineWidth=2.5;
    c.beginPath();c.arc(0,0,ring,0,full);c.stroke();c.shadowBlur=0;
    // Four turning brackets just outside the ring read as "locked on".
    c.lineWidth=3;c.beginPath();
    for(let i=0;i<4;i++){const a=turn+i*Math.PI/2;c.moveTo(Math.cos(a-.3)*(ring+8),Math.sin(a-.3)*(ring+8));
      c.arc(0,0,ring+8,a-.3,a+.3);}
    c.stroke();
  }
  c.restore();
}

export function drawNativeTargeting(view,state,now) {
  const input=view.input.snapshot(),self=state.actors[String(state.selfObjectId)];
  if(!self||self.dead||self.removed||self.hp<=0||state.result)return;
  const slots=state.skills?.[String(self.objectId)]||{};
  // Feedback and inspection are presentation-only. Never select a slot or
  // substitute their aim for the live input/cast path.
  const current=preview=>preview&&preview.skillId>0&&slots[String(preview.slot)]?.skillId===preview.skillId;
  const warning=current(input.rangeFeedback)&&input.rangeFeedback.expiresAt>now;
  const hover=!warning&&current(input.hoveredSkill);
  if(!warning&&!hover&&(!input.active||!input.selectedSlot||!input.aim))return;
  const slot=warning?input.rangeFeedback.slot:hover?input.hoveredSkill.slot:input.selectedSlot;
  const entry=slots[String(slot)];
  const skill=view.prepared.catalog.skills[String(entry?.skillId)];
  const from=visualPosition(self,now);
  let aim=input.aim;
  if(warning||hover){
    aim=input.lastMapAim||aim;
    if(!aim||!Number.isFinite(aim.x)||!Number.isFinite(aim.y)
        ||Math.hypot(aim.x-from.x,aim.y-from.y)<.001){
      const angle=(Number(self.cannonAngle)||0)*Math.PI/180,range=Number(skill?.iRange)||0;
      aim={x:from.x+Math.sin(angle)*range,y:from.y-Math.cos(angle)*range};
    }
  }
  // Show the selected point skill where "max range" will actually cast it.
  if(!warning&&!hover&&outOfRangePreference()===OUT_OF_RANGE_MAX&&selectionMode(skill,entry?.skillId)==='point')
    aim=clampToRange(from,aim,Number(skill.iRange)||0);
  const value=nativeSkillPreview(skill,from,aim);
  if(!value)return;
  const c=view.context,origin=view.screenPoint(value.from.x,value.from.y),zoom=view.camera.zoom;
  c.save();c.translate(origin.x,origin.y);c.scale(zoom,zoom);
  const shape=warning?null:value.shape;
  // A circle placed on the aim point always shows how far it can go.
  const placed=shape?.kind==='circle'&&shape.x!==undefined;
  const reach=Math.hypot(value.to.x-value.from.x,value.to.y-value.from.y);
  if(shape?.kind==='target'&&!hover){
    const picked=view.input.previewTarget?.(slot),at=picked&&visualPosition(picked,now);
    const target=at&&{x:at.x-value.from.x,y:at.y-value.from.y};
    const far=!!target&&Math.hypot(target.x,target.y)>value.range;
    drawRangeRing(c,value.range,far,now);
    drawTargetPick(c,{x:value.to.x-value.from.x,y:value.to.y-value.from.y},shape.radius,target,far,now);
  }
  else if(placed)drawRangeRing(c,value.range,reach>=value.range-RANGE_EDGE_MARGIN-1,now);
  else if(warning||hover||value.maxRing){c.strokeStyle=warning?'#ff0000':'#02f0ff';c.lineWidth=2;c.beginPath();c.arc(0,0,value.range,0,Math.PI*2);c.stroke();}
  // Same cyan as the line (select_arrow/select_rect) and cone previews, so
  // every skill area reads alike. Red stays reserved for the out-of-range ring.
  if(shape?.kind==='circle')drawSkillCircle(c,shape.x||0,shape.y||0,shape.radius,now);
  if(shape?.kind==='sector'){
    c.rotate(shape.rotation);c.beginPath();c.moveTo(0,36);
    for(let i=0;i<shape.angle;i++){const a=((180-shape.angle)/2+i)*Math.PI/180;c.lineTo(shape.radius*Math.cos(a),shape.radius*Math.sin(a)+36);}
    c.closePath();c.fillStyle='rgba(2,240,255,.4)';c.strokeStyle='rgba(2,240,255,.5)';c.lineWidth=3;c.fill();c.stroke();
  }
  c.restore();
  if(shape?.kind==='asset'){
    const sequence=resourceSequence(view.store,view.prepared.catalog.modePresentation?.resources?.[shape.asset]);
    if(sequence)view.drawSequence(sequence,Math.floor(Math.max(0,now-view.animationStart)/sequence.frameMs)%sequence.frames.length,
      shape.x,shape.y,shape.rotation,1,{scaleX:shape.scaleX,scaleY:shape.scaleY});
  }
}
