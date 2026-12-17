using System;
using System.Collections.Generic;
class Tests {
    static int count;
    static void Expect(bool ok, string msg) {
        if (!ok) throw new Exception(msg);
        count++;
    }
    static int Main() {
        try {
            var calls = new List<string>();
            Func<string, Button> make = n => new Button(n,43,0x100000,"press",()=>calls.Add(n));
            var p=make("pre"); var t=make("pause"); var n1=make("next"); var h=make("like");
            var g=Group.Match(new[]{p,t,n1,h});
            Expect(g!=null && g.Mask==31 && calls.Count==0,"read-only discovery");
            Expect(Group.Match(new[]{p,t,h})==null,"incomplete group");
            Expect(Group.Match(new[]{p,t,n1,make("play")})==null,"duplicate toggle");
            Expect(Group.Match(new[]{p,t,n1,make("unlike")}).Mask==23,"no guessed heart");
            Expect(Group.Match(new[]{p,t,n1,h,h}).Mask==23,"ambiguous heart");
            Expect(Group.Match(new[]{p,make("play"),n1,h}).Mask==15,"paused");
            Expect(Group.Match(new[]{p,new Button("play",57,0,"open",()=>{}),n1}).Mask==7,"menu play");
            Expect(Group.Match(new[]{p,make("playlist"),n1})==null,"playlist");
            Expect(Group.Match(new[]{p,t,new Button("next",41,0,"",()=>{})})==null,"wrong role");
            Expect(!new Button("pre",43,1,"press",()=>{}).Ready,"disabled");
            Expect(!new Button("like",43,0,"",()=>{}).Ready,"no action");
            Expect(!g.Send("like",()=>false),"stale PID");
            Expect(!g.Send("bad",()=>true) && calls.Count==0,"invalid command");
            foreach(var a in new[]{"previous","toggle","next","like"}) Expect(g.Send(a,()=>true),a);
            Expect(String.Join(",",calls)=="pre,pause,next,like","each action exactly once");
            Console.WriteLine("PASS "+count+" offline checks");return 0;
        } catch(Exception ex) { Console.Error.WriteLine("FAIL: "+ex.Message);return 1; }
    }
}
