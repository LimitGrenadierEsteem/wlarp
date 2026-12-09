use super::*;
use std::collections::HashSet;
type Set=HashSet<u32>;
#[derive(Debug,Default)]
pub(in super::super) struct LiveStats {
    pub peak:usize,pub peak_block:usize,pub cross_block:usize,pub iterations:usize,
}
fn add(set:&mut Set,v:V){if let V::Inst(i)=v{set.insert(i);}}
impl Module {
    pub(in super::super) fn ssa_liveness(&self)->Option<LiveStats>{
        let reached=self.reached();
        let n=self.blocks.len();
        if n>4096 || self.insts.len()>200_000{return None;}
        let mut defs=vec![Set::new();n];
        let mut uses=defs.clone();
        let mut edge:HashMap<(usize,usize),Set>=HashMap::new();
        for (b,block) in self.blocks.iter().enumerate().filter(|(b,_)|reached[*b]){
            for &i in &block.phis{
                defs[b].insert(i);
                if let Op::Phi(inc)=&self.insts[i as usize].op{
                    for &(v,p) in inc{if reached[p]{add(edge.entry((p,b)).or_default(),v);}}
                }
            }
            for &i in &block.body{
                for_each_operand(&self.insts[i as usize].op,|v|{
                    if let V::Inst(x)=v && !defs[b].contains(&x){uses[b].insert(x);}
                });
                if !self.is_void(self.insts[i as usize].ty){defs[b].insert(i);}
            }
            if let Some(Term::CondBr(V::Inst(x),_,_))=block.term && !defs[b].contains(&x){uses[b].insert(x);}
        }
        let mut ins=vec![Set::new();n];
        let mut outs=ins.clone();
        let mut stats=LiveStats::default();
        let mut settled=false;
        for iteration in 1..=64{
            let mut changed=false;
            let mut total=0usize;
            for b in (0..n).rev().filter(|&b|reached[b]){
                let mut out=Set::new();
                for &s in successors(self.blocks[b].term).iter(){
                    out.extend(ins[s].iter().copied());
                    if let Some(e)=edge.get(&(b,s)){out.extend(e.iter().copied());}
                }
                let mut input=uses[b].clone();
                input.extend(out.difference(&defs[b]).copied());
                changed |= input!=ins[b] || out!=outs[b];
                total=total.saturating_add(input.len()).saturating_add(out.len());
                if total>2_000_000{return None;}
                ins[b]=input;outs[b]=out;
            }
            stats.iterations=iteration;
            if !changed{settled=true;break;}
        }
        if !settled{return None;}
        let mut crossing=Set::new();
        for (b,block) in self.blocks.iter().enumerate().filter(|(b,_)|reached[*b]){
            let mut live=std::mem::take(&mut outs[b]);
            crossing.extend(live.iter().copied());
            let sample=|live:&Set,stats:&mut LiveStats|{
                if live.len()>stats.peak{stats.peak=live.len();stats.peak_block=b;}
            };
            sample(&live,&mut stats);
            if let Some(Term::CondBr(v,_,_))=block.term{add(&mut live,v);}
            sample(&live,&mut stats);
            for &i in block.body.iter().rev(){
                live.remove(&i);
                for_each_operand(&self.insts[i as usize].op,|v|add(&mut live,v));
                sample(&live,&mut stats);
            }
            for &i in &block.phis{live.remove(&i);}
        }
        stats.cross_block=crossing.len();
        Some(stats)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn phi_operands_are_edge_uses() {
        let mut m=Module::default();
        let entry=m.new_block(); let left=m.new_block(); let right=m.new_block(); let join=m.new_block();
        let ty=m.int(32); let one=m.i32(1); let two=m.i32(2);
        let a=m.bin(left,Bin::Add,one,two); let b=m.bin(right,Bin::Sub,one,two);
        let cond=m.bool(true);
        m.terminate(entry,Term::CondBr(cond,left,right));
        m.terminate(left,Term::Br(join)); m.terminate(right,Term::Br(join));
        let phi=m.phi(join,ty); m.set_phi(phi,vec![(a,left),(b,right)]);
        let g=m.global("test",ty,3); m.store(join,g,phi); m.terminate(join,Term::Ret);
        let s=m.ssa_liveness().unwrap();
        assert_eq!(s.peak,1); assert_eq!(s.cross_block,2);
    }
    #[test]
    fn dead_blocks_excluded() {
        let mut m=Module::default(); let e=m.new_block(); let d=m.new_block();
        let one=m.i32(1); let two=m.i32(2); let ty=m.int(32);
        let a=m.bin(e,Bin::Add,one,two); let b=m.bin(e,Bin::Sub,two,one);
        let c=m.bin(e,Bin::Mul,a,b);
        let g=m.global("test",ty,3); m.store(e,g,c); m.terminate(e,Term::Ret);
        m.bin(d,Bin::Add,a,b); m.terminate(d,Term::Ret);
        let s=m.ssa_liveness().unwrap(); assert_eq!(s.peak,2); assert_eq!(s.cross_block,0);
    }
    #[test]
    fn loop_phi_reaches_fixed_point() {
        let mut m=Module::default();
        let e=m.new_block(); let body=m.new_block(); let exit=m.new_block();
        let ty=m.int(32); let one=m.i32(1); let zero=m.i32(0);
        m.terminate(e,Term::Br(body));
        let phi=m.phi(body,ty); let next=m.bin(body,Bin::Add,phi,one);
        m.set_phi(phi,vec![(zero,e),(next,body)]);
        let cond=m.bool(true); m.terminate(body,Term::CondBr(cond,body,exit));
        let g=m.global("test",ty,3); m.store(exit,g,next); m.terminate(exit,Term::Ret);
        let s=m.ssa_liveness().unwrap(); assert_eq!(s.peak,1); assert_eq!(s.cross_block,1);
    }
}
