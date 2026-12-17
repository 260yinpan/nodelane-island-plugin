using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text;
using Accessibility;

sealed class Button {
    internal readonly string Name;
    internal readonly int Role;
    internal readonly bool Ready;
    internal readonly Action Invoke;
    internal Button(string name,int role,int state,string verb,Action invoke) {
        Name=name; Role=role; Invoke=invoke;
        Ready=state>=0 && (state & 1)==0 && !String.IsNullOrWhiteSpace(verb) && invoke!=null;
    }
}

sealed class Group {
    internal static readonly string[] Actions={"previous","toggle","next","like"};
    readonly Button[] buttons=new Button[4];
    internal int Mask {
        get {
            int m=buttons[1].Name=="pause"?16:0;
            for(int i=0;i<4;i++) if(buttons[i]!=null && buttons[i].Ready) m|=1<<i;
            return m;
        }
    }
    internal static Group Match(IEnumerable<Button> siblings) {
        var g=new Group(); int hearts=0;
        foreach(var b in siblings) {
            if(b.Role!=43 && b.Role!=57) continue;
            int i;
            switch(b.Name) {
                case "pre": i=0; break;
                case "play": case "pause": i=1; break;
                case "next": i=2; break;
                case "like": i=3; hearts++; break;
                default: continue;
            }
            if(i!=3 && g.buttons[i]!=null) return null;
            g.buttons[i]=b;
        }
        if(hearts!=1) g.buttons[3]=null;
        for(int i=0;i<3;i++) if(g.buttons[i]==null) return null;
        return g;
    }
    internal bool Send(string action,Func<bool> valid) {
        int i=Array.IndexOf(Actions,action);
        if(i<0 || (Mask & (1<<i))==0 || !valid()) return false;
        buttons[i].Invoke(); return true;
    }
}

sealed class CloudControls {
    static readonly string Image = GetImage();
    static string GetImage() {
        string dir = Environment.GetEnvironmentVariable("ISLAND_CLOUDMUSIC_DIR");
        if (String.IsNullOrWhiteSpace(dir) || dir.Length < 4 || !Char.IsLetter(dir[0]) ||
            dir[1] != ':' || dir[2] != '\\' || dir.Contains("..")) return null;
        return System.IO.Path.Combine(dir, "cloudmusic.exe");
    }
    const string HostClass="OrpheusBrowserHost";
    [DllImport("user32.dll",CharSet=CharSet.Unicode)] static extern IntPtr FindWindowExW(IntPtr parent,IntPtr after,string cls,string title);
    delegate bool Handler(IntPtr hwnd,IntPtr data);
    [DllImport("user32.dll")] static extern bool EnumChildWindows(IntPtr host,Handler cb,IntPtr data);
    [DllImport("user32.dll")] static extern bool IsChild(IntPtr host,IntPtr view);
    [DllImport("user32.dll")] static extern bool IsWindowEnabled(IntPtr hwnd);
    [DllImport("user32.dll")] static extern bool IsHungAppWindow(IntPtr hwnd);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr hwnd,out int pid);
    [DllImport("user32.dll",CharSet=CharSet.Unicode)] static extern int GetClassNameW(IntPtr hwnd,StringBuilder name,int size);
    [DllImport("oleacc.dll")] static extern int AccessibleObjectFromWindow(IntPtr hwnd,uint id,ref Guid iid,[MarshalAs(UnmanagedType.Interface)]out IAccessible root);
    [DllImport("oleacc.dll")] static extern int AccessibleChildren(IAccessible root,int start,int count,[Out,MarshalAs(UnmanagedType.LPArray,SizeParamIndex=2)]object[] items,out int got);
    [StructLayout(LayoutKind.Sequential,CharSet=CharSet.Unicode)]
    struct Entry {
        public uint size,usage; public int pid; public UIntPtr heap;
        public uint mod,threads; public int parent,priority; public uint flags;
        [MarshalAs(UnmanagedType.ByValTStr,SizeConst=260)] public string exe;
    }
    [DllImport("kernel32.dll")] static extern IntPtr CreateToolhelp32Snapshot(uint flags,uint pid);
    [DllImport("kernel32.dll",CharSet=CharSet.Unicode)] static extern bool Process32FirstW(IntPtr snap,ref Entry entry);
    [DllImport("kernel32.dll",CharSet=CharSet.Unicode)] static extern bool Process32NextW(IntPtr snap,ref Entry entry);
    [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr handle);
    static int Parent(int id) {
        IntPtr snap=CreateToolhelp32Snapshot(2,0);
        if(snap==new IntPtr(-1)) return 0;
        try {
            Entry e=new Entry();e.size=(uint)Marshal.SizeOf(typeof(Entry));
            for(bool ok=Process32FirstW(snap,ref e);ok;ok=Process32NextW(snap,ref e)) if(e.pid==id) return e.parent;
            return 0;
        } finally { CloseHandle(snap); }
    }
    static int Owner(IntPtr hwnd) {
        int pid; return GetWindowThreadProcessId(hwnd,out pid)==0 ? 0 : pid;
    }
    static bool Target(Process p) {
        return !p.HasExited && String.Equals(p.MainModule.FileName,Image,StringComparison.OrdinalIgnoreCase);
    }
    IntPtr host,view;
    Process ui,log;
    int nodes;
    readonly Stopwatch timer=Stopwatch.StartNew();
    bool Valid() {
        var cls=new StringBuilder(128);
        return !log.HasExited && !ui.HasExited && Owner(host)==ui.Id && Owner(view)==ui.Id &&
            (host==view || IsChild(host,view)) && GetClassNameW(host,cls,cls.Capacity)>0 && cls.ToString()==HostClass &&
            IsWindowEnabled(host) && !IsHungAppWindow(host) && timer.ElapsedMilliseconds<2000;
    }
    Button Inspect(IAccessible item,int role,string name) {
        int state=-1; string verb=null;
        try {
            object raw=item.get_accState(0);
            if(raw is int) state=(int)raw;
            verb=item.get_accDefaultAction(0);
        } catch(COMException) { state=-1; }
        return new Button(name,role,state,verb,delegate {
            if(!name.Equals(item.get_accName(0)) || !role.Equals(item.get_accRole(0)) ||
                !Inspect(item,role,name).Ready || !Valid()) throw new InvalidOperationException();
            item.accDoDefaultAction(0);
        });
    }
    Group Walk(IAccessible root,int depth) {
        if(root==null || depth>15) return null;
        if(++nodes>1800 || timer.ElapsedMilliseconds>=2000) throw new TimeoutException();
        int n=Math.Min(250,root.accChildCount);
        if(n<=0) return null;
        var items=new object[n]; int got;
        if(AccessibleChildren(root,0,n,items,out got)<0) return null;
        var nested=new List<IAccessible>(); var buttons=new List<Button>();
        for(int j=0;j<got;j++) {
            if(timer.ElapsedMilliseconds>=2000) throw new TimeoutException();
            var child=items[j] as IAccessible;
            if(child==null) continue;
            try {
                int role=Convert.ToInt32(child.get_accRole(0));
                if(role==43 || role==57) {
                    string name=child.get_accName(0);
                    if(name=="pre" || name=="play" || name=="pause" || name=="next" || name=="like")
                        buttons.Add(Inspect(child,role,name));
                } else if(role!=41) nested.Add(child);
            } catch(COMException) { }
        }
        var group=Group.Match(buttons);
        if(group!=null) return group;
        for(int i=nested.Count-1;i>=0;i--) {
            try {group=Walk(nested[i],depth+1);} catch(COMException) {continue;}
            if(group!=null) return group;
        }
        return null;
    }
    Group Find() {
        var windows=new List<IntPtr>{host};
        EnumChildWindows(host,delegate(IntPtr h,IntPtr unused){
            if(Owner(h)==ui.Id) windows.Add(h);
            return windows.Count<33;
        },IntPtr.Zero);
        foreach(IntPtr h in windows) {
            view=h;
            if(!Valid()) continue;
            Guid iid=typeof(IAccessible).GUID; IAccessible root;
            if(AccessibleObjectFromWindow(h,0xfffffffc,ref iid,out root)!=0) continue;
            try {var g=Walk(root,0); if(g!=null) return g;} catch(COMException) { }
        }
        return null;
    }
    int Run(int id,string action) {
        using(log=Process.GetProcessById(id)) {
            if(!Target(log)) return 65;
            int parent=Parent(id);
            IntPtr cursor=IntPtr.Zero;
            for(int k=0;k<64;k++) {
                cursor=FindWindowExW(IntPtr.Zero,cursor,HostClass,null);
                if(cursor==IntPtr.Zero) break;
                int owner=Owner(cursor);
                if(owner<=0 || (owner!=id && owner!=parent)) continue;
                if(host!=IntPtr.Zero) return 66;
                host=cursor;
            }
            if(host==IntPtr.Zero) return 66;
            using(ui=Process.GetProcessById(Owner(host))) {
                if(!Target(ui) || (ui.Id!=id && (ui.Id!=parent || ui.StartTime>log.StartTime))) return 65;
                var g=Find();
                if(g==null || !Valid()) return 67;
                if(action=="status") {
                    int mask=g.Mask;
                    Console.WriteLine("pid={0} ui={1} mask={2} previous={3} toggle={4} next={5} like={6} playing={7} liked=unknown ms={8}",id,ui.Id,mask,(mask&1)!=0,(mask&2)!=0,(mask&4)!=0,(mask&8)!=0,(mask&16)!=0,timer.ElapsedMilliseconds);
                    return mask;
                }
                return g.Send(action,Valid)?0:68;
            }
        }
    }
    [STAThread] static int Main(string[] args) {
        int id;
        if(args.Length!=2 || !Int32.TryParse(args[0],out id) || id<=0 ||
           (args[1]!="status" && Array.IndexOf(Group.Actions,args[1])<0)) return 64;
        try {return new CloudControls().Run(id,args[1]);}
        catch(ArgumentException) {return 65;}
        catch(TimeoutException) {return 69;}
        catch(Exception) {return 70;}
    }
}
