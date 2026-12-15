// title: QoS laboratory
// tags: listen, topics, qos
// needs: none
// expect: buffered: 8 events, last n99
// expect: latest: 1 events, last n99
//
// Two subscriptions to one topic, one burst of a hundred events. The
// difference between latest and buffered is the output: latest keeps only
// the newest event, buffered the last `depth` of them.
let subs = #{
    latest:   msg::subscribe("demo/pg/burst", #{ qos: "latest" }),
    buffered: msg::subscribe("demo/pg/burst", #{ qos: "buffered", depth: 8 }),
};
for i in 0..100 { msg::publish("demo/pg/burst", `n${i}`); }
for name in subs.keys() {
    let n = 0; let last = "";
    loop {
        let e = subs[name].next(20);
        if e == () { break; }
        n += 1;
        last = e.bytes.as_string();
    }
    print(`${name}: ${n} events, last ${last}`);
}
for name in subs.keys() { subs[name].close(); }
