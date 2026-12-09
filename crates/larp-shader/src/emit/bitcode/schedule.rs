//! Conservative local scheduling: sink single-use ALU values towards their
//! consumers without crossing any non-ALU instruction or CFG edge.
use super::*;

fn alu(op: &Op) -> bool {
    matches!(op, Op::Bin(..) | Op::Cast(..) | Op::Cmp(..) | Op::Select(..) | Op::Extract(..))
}

impl Module {
    pub(super) fn schedule_lifetimes(&mut self) -> usize {
        // Only accept a measured improvement in the bounded SSA estimate.
        // No changes if the analysis cannot converge within its budget.
        let Some(before) = self.ssa_liveness() else { return 0; };
        let mut undo = Vec::new();
        let n = self.insts.len();
        let mut uses = vec![0u8; n];
        let mut user = vec![None; n];
        let mut segment = vec![0usize; n];
        let mut serial = 0usize;
        let reached = self.reached();
        let mut note = |v: V, by: Option<u32>| {
            if let V::Inst(i) = v {
                let i = i as usize;
                uses[i] = uses[i].saturating_add(1);
                user[i] = if uses[i] == 1 { by } else { None };
            }
        };
        for (b, block) in self.blocks.iter().enumerate() {
            if !reached[b] { continue; }
            for &i in &block.phis {
                for_each_operand(&self.insts[i as usize].op, |v| note(v,None));
            }
            serial += 1;
            for &i in &block.body {
                let op = &self.insts[i as usize].op;
                if alu(op) {
                    segment[i as usize] = serial;
                } else {
                    serial += 1;
                }
                for_each_operand(op, |v| note(v,Some(i)));
            }
            if let Some(Term::CondBr(v,..)) = block.term { note(v,None); }
        }
        let movable: Vec<bool> = (0..n).map(|i| {
            segment[i] != 0 && uses[i] == 1 &&
                user[i].is_some_and(|u| segment[u as usize] == segment[i])
        }).collect();
        let mut changed = 0usize;
        let mut stack = Vec::new();
        let mut deps = Vec::new();
        for (b, block) in self.blocks.iter_mut().enumerate() {
            if !reached[b] || !block.body.iter().any(|&i| movable[i as usize]) { continue; }
            let mut out = Vec::with_capacity(block.body.len());
            for &root in &block.body {
                if movable[root as usize] { continue; }
                stack.push((root,false));
                while let Some((i,ready)) = stack.pop() {
                    if ready { out.push(i); continue; }
                    stack.push((i,true));
                    deps.clear();
                    for_each_operand(&self.insts[i as usize].op, |v| {
                        if let V::Inst(d) = v && movable[d as usize] { deps.push(d); }
                    });
                    for &d in deps.iter().rev() { stack.push((d,false)); }
                }
            }
            // A well-formed SSA body has every movable value emitted once.
            if out.len() == block.body.len() {
                if out != block.body {
                    undo.push((b, std::mem::replace(&mut block.body, out)));
                    changed += 1;
                }
            }
        }
        if changed != 0 && !self.ssa_liveness().is_some_and(|after| after.peak < before.peak) {
            for (b, original) in undo { self.blocks[b].body = original; }
            return 0;
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn id(v: V) -> u32 { let V::Inst(i) = v else {panic!("expected instruction")}; i }
    #[test]
    fn sinks_single_use_alu_and_reduces_peak() {
        let mut m=Module::default(); let b=m.new_block();
        let one=m.i32(1); let two=m.i32(2); let ty=m.int(32);
        let a=m.bin(b,Bin::Add,one,two);
        let c=m.bin(b,Bin::Sub,two,one);
        let d=m.bin(b,Bin::Mul,one,two);
        let x=m.bin(b,Bin::Add,a,one);
        let y=m.bin(b,Bin::Add,c,one);
        let q=m.bin(b,Bin::Add,d,one);
        let u=m.bin(b,Bin::Add,x,y);
        let z=m.bin(b,Bin::Add,u,q);
        let g=m.global("test",ty,3); m.store(b,g,z); m.terminate(b,Term::Ret);
        let before=m.ssa_liveness().unwrap().peak;
        assert_eq!(m.schedule_lifetimes(),1);
        assert_eq!(m.blocks[b].body[..8],[id(a),id(x),id(c),id(y),id(u),id(d),id(q),id(z)]);
        assert!(m.ssa_liveness().unwrap().peak < before);
        assert_eq!(m.schedule_lifetimes(),0);
    }
    #[test]
    fn never_crosses_store_or_moves_multi_use_value() {
        let mut m=Module::default(); let b=m.new_block();
        let one=m.i32(1); let two=m.i32(2); let ty=m.int(32);
        let a=m.bin(b,Bin::Add,one,two);
        let c=m.bin(b,Bin::Sub,two,one);
        let g=m.global("test",ty,3); m.store(b,g,c);
        let x=m.bin(b,Bin::Add,a,one);
        let y=m.bin(b,Bin::Add,a,x);
        m.store(b,g,y); m.terminate(b,Term::Ret);
        let old=m.blocks[b].body.clone();
        assert_eq!(m.schedule_lifetimes(),0);
        assert_eq!(m.blocks[b].body,old);
    }

    #[test]
    fn rejects_schedule_with_unchanged_peak() {
        let mut m=Module::default(); let b=m.new_block();
        let one=m.i32(1); let two=m.i32(2); let ty=m.int(32);
        let a=m.bin(b,Bin::Add,one,two); let c=m.bin(b,Bin::Sub,two,one);
        let d=m.bin(b,Bin::Mul,one,two); let x=m.bin(b,Bin::Add,a,one);
        let y=m.bin(b,Bin::Add,c,d); let z=m.bin(b,Bin::Add,x,y);
        let g=m.global("test",ty,3); m.store(b,g,z); m.terminate(b,Term::Ret);
        let old=m.blocks[b].body.clone();
        assert_eq!(m.schedule_lifetimes(),0);
        assert_eq!(m.blocks[b].body,old);
    }
}
