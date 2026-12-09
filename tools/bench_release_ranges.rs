//! Standalone benchmark; rustc --edition=2024 -O tools/bench_release_ranges.rs -o target/bench_release_ranges.exe
#[path = "../crates/larp-gpu/src/host/release_ranges.rs"]
mod actual;
use std::{borrow::Cow, hint::black_box, time::Instant};
fn linear(into: &mut Cow<'_,[(usize,usize)]>, ranges:&[(usize,usize)], mut duplicate:impl FnMut((usize,usize))) {
    for &r in ranges { if into.contains(&r) { duplicate(r); } else { into.to_mut().push(r); } }
}
fn run(back:&[(usize,usize)], ranges:&[(usize,usize)], indexed:bool, reps:usize)->f64 {
    let start=Instant::now();
    for _ in 0..reps {
        let mut into=Cow::Borrowed(black_box(back));
        let mut dup=0usize;
        if indexed { actual::merge_release_ranges(&mut into,black_box(ranges),|_|dup+=1); }
        else { linear(&mut into,black_box(ranges),|_|dup+=1); }
        black_box((&into,dup));
    }
    start.elapsed().as_secs_f64()*1e6/reps as f64
}
fn main() {
    for n in [8,32,64,128,256,1024,4096] {
        let back:Vec<_>=(0..n).map(|i|(i*4,i*4+8)).collect();
        for mode in ["duplicate","mixed","unique"] {
            let ranges:Vec<_>=(0..n).map(|i| match mode {
                "duplicate"=>back[i],
                "unique"=>(n*4+i*4,n*4+i*4+8),
                _ if i%2==0=>back[i],
                _=>(n*4+i*4,n*4+i*4+8)
            }).collect();
            let mut a=Cow::Borrowed(back.as_slice()); let mut b=a.clone();
            let mut da=Vec::new();let mut db=Vec::new();
            linear(&mut a,&ranges,|r|da.push(r));
            actual::merge_release_ranges(&mut b,&ranges,|r|db.push(r));
            assert_eq!(a,b);assert_eq!(da,db);
            let reps=(200000/n).clamp(16,4000);
            let mut x=Vec::new();let mut y=Vec::new();
            for k in 0..8 {
                let (l,h)=if k%2==0{(run(&back,&ranges,false,reps),run(&back,&ranges,true,reps))}
                else{let h=run(&back,&ranges,true,reps);(run(&back,&ranges,false,reps),h)};
                if k>0{x.push(l);y.push(h);}
            }
            x.sort_by(f64::total_cmp);y.sort_by(f64::total_cmp);
            println!("{n:4} {mode:9} linear={:.3}us hybrid={:.3}us speedup={:.3}x",x[3],y[3],x[3]/y[3]);
        }
    }
}
