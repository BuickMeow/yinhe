use super::*;
use crate::cull::tests::headless_device;
#[test]
#[ignore]
fn upload_probe() {
    let (device, q) = headless_device().expect("GPU");
    for n in [10000, 1000000] {
        let mut a = vec![[0u32; 3]; n];
        for (i, x) in a.iter_mut().enumerate() {
            x[0] = i as u32;
        }
        let mut layer = LayerSlot::new(&device);
        layer.upload_owned(&device, &q, 0, a.clone());
        q.submit([]);
        device.poll(PollType::wait_indefinitely()).expect("poll");
        for case in ["same", "middle", "scroll", "edges"] {
            let mut b = a.clone();
            match case {
                "middle" => b[n / 2][1] = 1,
                "scroll" => b.rotate_left(1),
                "edges" => {
                    b[0][0] = 1;
                    b[n - 1][0] = 0;
                }
                _ => {}
            }
            let mut samples = [vec![], vec![]];
            for round in 0..84 {
                for (step, mode) in [round % 2, 1 - round % 2].into_iter().enumerate() {
                    let next = if step == 0 { b.clone() } else { a.clone() };
                    let t = std::time::Instant::now();
                    if mode == 0 {
                        layer.upload_force(&device, &q, |v| *v = next);
                    } else {
                        layer.upload_owned(&device, &q, (round + 1) as u64, next);
                    }
                    q.submit([]);
                    device.poll(PollType::wait_indefinitely()).expect("poll");
                    if round >= 4 {
                        samples[mode].push(t.elapsed().as_nanos() / 1000);
                    }
                }
            }
            for s in &mut samples {
                s.sort_unstable();
            }
            println!(
                "{n} {case} median/p95 us {:?}",
                samples.map(|s| (s[39], s[75]))
            );
        }
    }
}

#[test]
fn patch_reconstructs_exact_uploaded_bytes() {
    for n in [1, 255, 256, 257, 512, 513, 10000] {
        let old = vec![0u8; n * 12];
        assert!(dirty_bytes(&old, &old).is_empty());
        for idx in [0, n / 2, n - 1] {
            for other in [idx, n - 1] {
                let mut new = old.clone();
                new[idx * 12] = 1;
                new[other * 12 + 11] = 128;
                let mut gpu = old.clone();
                let r = dirty_bytes(&old, &new);
                assert_eq!((r.start % 4, r.end % 4), (0, 0));
                gpu[r.clone()].copy_from_slice(&new[r]);
                assert_eq!(gpu, new);
            }
        }
    }
}
