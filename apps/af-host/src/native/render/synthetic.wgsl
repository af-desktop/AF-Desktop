struct Vertex {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
    @location(1) @interpolate(flat) size: vec2f,
    @location(2) @interpolate(flat) style: vec2f,
}
@vertex fn vs(@location(0) position: vec2f, @location(1) uv: vec2f,
             @location(2) size: vec2f, @location(3) style: vec2f) -> Vertex {
    var v: Vertex;
    v.position = vec4f(position, 0.0, 1.0);
    v.uv = uv; v.size = size; v.style = style;
    return v;
}
const SURFACE = vec3f(0.106, 0.145, 0.188);
const EDGE = vec3f(0.49, 0.576, 0.659);
const INK = vec3f(0.929, 0.961, 0.969);
const MUTED = vec3f(0.49, 0.62, 0.69);
const ACCENT = vec3f(0.659, 0.855, 0.863);
const COVER = vec3f(0.835, 0.576, 0.475);
fn rounded(p: vec2f, size: vec2f, radius: f32) -> f32 {
    let q = abs(p-size*0.5)-size*0.5+radius;
    return length(max(q,vec2f(0.0)))+min(max(q.x,q.y),0.0)-radius;
}
fn mask(distance: f32) -> f32 { return 1.0-smoothstep(-0.65,0.65,distance); }
fn bar(p: vec2f, center: vec2f, size: vec2f) -> f32 {
    if min(size.x,size.y)<=0.0 { return 0.0; }
    return mask(rounded(p-center+size*0.5,size,min(size.x,size.y)*0.45));
}
fn rgba(color: vec3f, alpha: f32) -> vec4f { return vec4f(color*alpha,alpha); }
fn digit(p: vec2f, value: u32) -> f32 {
    let masks = array<u32,10>(63u,6u,91u,79u,102u,109u,125u,7u,127u,111u);
    let bits = masks[min(value,9u)];
    let centers = array<vec2f,7>(vec2f(0.5,0.08),vec2f(0.91,0.27),vec2f(0.91,0.73),vec2f(0.5,0.92),vec2f(0.09,0.73),vec2f(0.09,0.27),vec2f(0.5,0.5));
    var result = 0.0;
    for (var n=0u; n<7u; n++) {
        let extent = select(vec2f(0.13,0.34),vec2f(0.64,0.10),n==0u || n==3u || n==6u);
        let d = abs(p-centers[n])-extent*0.5;
        let coverage = 1.0-smoothstep(-0.025,0.025,max(d.x,d.y));
        if (bits & (1u<<n)) != 0u { result=max(result,coverage); }
    }
    return result;
}
@fragment fn fs(v: Vertex) -> @location(0) vec4f {
    var kind=u32(v.style.x);
    var size=v.size;
    var p=v.uv*size;
    if kind>=16u { kind-=16u; p=vec2f(p.y,size.x-p.x); size=size.yx; }
    let opacity=v.style.y;
    let unit=max(0.5,size.y/22.0);
    if kind==0u || kind==1u || kind==2u {
        let radius=floor(min(size.x,size.y)*0.25);
        let d=rounded(p,size,radius);
        let border=mask(d)-mask(d+1.0);
        var color=mix(SURFACE,EDGE,border*0.75);
        var alpha=mask(d)*0.94;
        if kind!=0u {
            color=mix(SURFACE,ACCENT,0.16);
            let middle=size*0.5;
            let grip_scale=max(0.75,size.y/7.0);
            for (var n=0; n<3; n++) {
                let center=middle+vec2f(f32(n-1)*4.0*grip_scale,0.0);
                let shape=select(mask(length(p-center)-1.05*grip_scale),bar(p,center,vec2f(1.1,3.5)*grip_scale),kind==2u);
                color=mix(color,INK,shape);
            }
        }
        return rgba(color,alpha*opacity);
    }
    if kind==8u { return rgba(COVER,opacity); }
    if kind==7u { return rgba(EDGE,opacity); }
    if kind==3u {
        let side=min(size.y-2.0,size.x*0.32);
        let center=vec2f(side*0.5+1.0,size.y*0.5);
        let cover=mask(rounded(p-center+vec2f(side*0.5),vec2f(side),side*0.17));
        let disc=mask(length(p-center)-side*0.3);
        let label=mask(length(p-center)-side*0.09);
        var color=mix(COVER,COVER*0.55,clamp(p.y/max(side,1.0),0.0,1.0));
        color=mix(color,SURFACE,disc*0.9); color=mix(color,INK,label*0.8);
        let left=side+6.0*unit;
        let available=max(0.0,size.x-left-15.0*unit);
        let title=bar(p,vec2f(left+available*0.43,size.y*0.34),vec2f(available*0.86,2.6*unit));
        let subtitle=bar(p,vec2f(left+available*0.3,size.y*0.66),vec2f(available*0.6,1.9*unit));
        let play_center=vec2f(size.x-6.0*unit,size.y*0.5);
        let q=(p-play_center)/unit;
        let play=mask(max(abs(q.y)-(3.0-q.x)*0.72,max(-q.x-2.2,q.x-3.0)));
        let text=max(title,max(subtitle,play));
        return rgba(mix(color,mix(MUTED,INK,max(title,play)),text),max(cover,text)*opacity);
    }
    if kind==4u {
        let width=max(1.0,size.x-8.0*unit);
        let first=bar(p,vec2f(size.x*0.5,size.y*0.36),vec2f(width*0.86,2.4*unit));
        let second=bar(p,vec2f(size.x*0.42,size.y*0.69),vec2f(width*0.61,1.8*unit));
        return rgba(mix(MUTED,ACCENT,first),max(first,second)*opacity);
    }
    if kind==5u {
        let height=min(size.y*0.72,size.x/3.15);
        let width=height*0.44;
        let gap=width*0.33;
        let total=width*4.0+gap*3.0+width*0.4;
        let origin=vec2f((size.x-total)*0.5,(size.y-height)*0.5);
        let digits=array<u32,4>(1u,0u,2u,4u);
        var value=0.0;
        for(var n=0u;n<4u;n++) {
            let x=f32(n)*(width+gap)+select(0.0,width*0.4,n>=2u);
            value=max(value,digit((p-origin-vec2f(x,0.0))/vec2f(width,height),digits[n]));
        }
        let colon=origin+vec2f(2.0*width+gap*1.5,height*0.5);
        value=max(value,max(mask(length(p-colon-vec2f(0.0,height*0.18))-0.9),mask(length(p-colon+vec2f(0.0,height*0.18))-0.9)));
        return rgba(INK,value*opacity);
    }
    if kind==6u {
        let heights=array<f32,7>(0.3,0.52,0.43,0.79,0.61,0.94,0.68);
        let step=min(5.0*unit,size.x/12.0);
        var value=0.0;
        for(var n=0u;n<7u;n++) {
            let h=heights[n]*size.y*0.72;
            let center=vec2f(3.0*unit+f32(n)*step,size.y*0.83-h*0.5);
            value=max(value,bar(p,center,vec2f(step*0.48,h)));
        }
        let left=step*7.0+4.0*unit;
        let remaining=max(0.0,size.x-left);
        let top=bar(p,vec2f(left+remaining*0.4,size.y*0.32),vec2f(remaining*0.8,2.2*unit));
        let bottom=bar(p,vec2f(left+remaining*0.28,size.y*0.65),vec2f(remaining*0.56,2.0*unit));
        return rgba(mix(MUTED,ACCENT,value),max(value,max(top,bottom))*opacity);
    }
    return vec4f(0.0);
}
