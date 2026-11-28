//! WorkBuddy 官方客户端积分汇总，浏览器授权连接。
use super::{Account,Snapshot};
use serde_json::Value;
use std::{io::Read,sync::mpsc,time::Duration};
#[derive(Clone,Debug)]
#[derive(serde::Serialize,serde::Deserialize)]
pub struct Credits {
    pub remaining:f64,
    /// 周期累计已用积分（来自资源接口 CycleUsedCapacity）；非官网来源为 0。
    #[serde(default)]
    pub used:f64,
    /// 今日消耗：由本地每日基线推算，None 表示无法推算。
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub today_used:Option<f64>,
    pub packages:Vec<(String,f64)>,
}
impl Credits {
    pub fn compact(&self)->String{super::deepseek::Balance{currency:"CNY".into(),total:self.remaining,granted:0.0,topped_up:0.0}.compact().trim_start_matches('¥').to_owned()}
    pub fn full(&self)->String{let text=super::deepseek::Balance{currency:"CNY".into(),total:self.remaining,granted:0.0,topped_up:0.0}.full(self.remaining);text.trim_start_matches('¥').trim_end_matches('0').trim_end_matches('.').to_owned()}
}
pub fn parse(value:&Value)->Result<Snapshot,String>{
    if value["code"].as_i64()!=Some(0){return Err("WorkBuddy 积分接口暂未返回结果，请稍后重试".into());}
    let data=&value["data"];let rows=data["Packages"].as_array().ok_or("积分接口缺少资源包数据")?;
    let mut packages=Vec::new();let mut remaining=0.0;let mut used=0.0;
    for row in rows{
        let amount=row["CycleRemainCapacity"].as_f64().or_else(||row["CycleRemainCapacity"].as_str().and_then(|s|s.parse().ok())).filter(|n|n.is_finite()&&*n>=0.0).ok_or("积分余额字段无效")?;
        remaining+=amount;
        // 周期累计已用：官网字段 CycleUsedCapacity，缺失按 0。
        used+=num(&row["CycleUsedCapacity"]);
        packages.push((row["PackageCode"].as_str().unwrap_or_default().into(),amount));
    }
    if !remaining.is_finite(){return Err("积分余额超出范围".into());}
    if let Some(groups)=data["CreditGroups"].as_array(){
        packages.clear();for group in groups{
            let label=match group["Kind"].as_str(){Some("plan_base")=>"套餐",Some("plan_bonus")=>"加赠",Some("addon")=>"加量包",Some("benefit")=>"赠送",_=>continue};
            if let Some(amount)=group["CycleRemainCapacity"].as_f64().or_else(||group["CycleRemainCapacity"].as_str().and_then(|s|s.parse::<f64>().ok())).filter(|n|n.is_finite()&&*n>0.0){packages.push((label.into(),amount));}
        }
    }else{packages.clear();}
    Ok(Snapshot{plan:data["SubscriptionPackageName"].as_str().unwrap_or_default().into(),credits:Some(Credits{remaining,used,today_used:None,packages}),at:chrono::Utc::now().timestamp(),..Default::default()})
}
/// 只读签到状态（来自 /billing/meter/checkin-activity-status）。
/// 仅用于提醒，绝不触发签到写操作。
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Checkin {
    pub active: bool,
    pub today_checked_in: bool,
    pub streak_days: u32,
    pub daily_credit: f64,
    pub today_credit: f64,
    pub is_streak_day: bool,
    pub next_streak_day: u32,
    pub checkin_dates: Vec<String>,
    pub activity_name: String,
}

/// 只读 Buddy 旅行状态（来自 /activity/growth/buddy/info）。字段宽松解析，避免官网改版导致主流程失败。
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Buddy {
    pub name: String,
    pub rarity: String,
    pub state: String,
    pub traveling: bool,
    pub claimable: bool,
    pub return_at: i64,
    pub raw: String,
}

fn num(v:&Value)->f64{
    v.as_f64().or_else(||v.as_str().and_then(|s|s.parse().ok())).filter(|n|n.is_finite()).unwrap_or(0.0)
}
fn u64v(v:&Value)->u64{
    v.as_u64().or_else(||v.as_str().and_then(|s|s.parse().ok())).unwrap_or(0)
}
fn first_str<'a>(v:&'a Value, keys:&[&str])->String{
    keys.iter().find_map(|k|v.get(*k).and_then(Value::as_str).filter(|s|!s.is_empty())).unwrap_or_default().into()
}
fn first_bool(v:&Value,keys:&[&str])->bool{
    keys.iter().find_map(|k|v.get(*k).and_then(Value::as_bool)).unwrap_or(false)
}

/// 解析签到状态；非 0 code 或缺 data 一律 None（不影响积分主体展示）。
pub fn parse_checkin(value:&Value)->Option<Checkin>{
    if value["code"].as_i64()!=Some(0){return None;}
    let d=&value["data"];
    if !d.is_object(){return None;}
    Some(Checkin{
        active:d["active"].as_bool().unwrap_or(false),
        today_checked_in:d["today_checked_in"].as_bool().unwrap_or(false),
        streak_days:u64v(&d["streak_days"]) as u32,
        daily_credit:num(&d["daily_credit"]),
        today_credit:num(&d["today_credit"]),
        is_streak_day:d["is_streak_day"].as_bool().unwrap_or(false),
        next_streak_day:u64v(&d["next_streak_day"]) as u32,
        checkin_dates:d["checkin_dates"].as_array().map(|a|a.iter().filter_map(|v|v.as_str().map(str::to_owned)).collect()).unwrap_or_default(),
        activity_name:first_str(d,&["activity_name","theme_name","season"]),
    })
}

/// 宽松解析 Buddy 旅行状态：官网字段可能嵌套在 travel 子对象里，也可能直接平铺。
pub fn parse_buddy(value:&Value)->Option<Buddy>{
    if value["code"].as_i64()!=Some(0){return None;}
    let d=&value["data"];
    if !d.is_object(){return None;}
    let travel=d.get("travel").filter(|v|v.is_object());
    let base=travel.unwrap_or(d);
    let state=first_str(base,&["status","state","phase","travel_status"]);
    let traveling=first_bool(base,&["traveling","is_traveling","on_travel","in_travel"])
        || matches!(state.as_str(),"traveling"|"travel"|"on_travel"|"away");
    let claimable=first_bool(base,&["claimable","can_claim","reward_claimable","has_reward"])
        || matches!(state.as_str(),"claimable"|"back"|"returned"|"finished");
    let return_at={
        u64v(&base["return_at"]).max(u64v(&base["back_at"]))
            .max(u64v(&base["end_time"])).max(u64v(&base["travel_end_time"]))
            .max(u64v(&base["arrival_at"])) as i64
    };
    Some(Buddy{
        name:first_str(d,&["name","pet_name","buddy_name","nickname"]),
        rarity:first_str(d,&["rarity","grade","level"]),
        state,
        traveling,
        claimable,
        return_at,
        raw:d.to_string().chars().take(200).collect(),
    })
}

fn valid_origin(origin:&str)->bool{matches!(origin,"https://www.codebuddy.cn"|"https://www.workbuddy.cn")}
fn slot(uid:&str)->String{ring::digest::digest(&ring::digest::SHA256,uid.as_bytes()).as_ref().iter().map(|b|format!("{b:02x}")).collect()}
#[derive(serde::Serialize,serde::Deserialize)]
struct Session { origin:String, ua:String, cookie:String, #[serde(default)] auth:Option<Auth> }
#[derive(serde::Serialize,serde::Deserialize)]
#[serde(rename_all="camelCase")]
struct Auth{
    access_token:String,
    #[serde(default)] refresh_token:String,
    #[serde(default)] domain:String,
    #[serde(default)] uid:String,
}

fn session_path(id:&str)->Result<std::path::PathBuf,String>{
    if id.len()!=64 || !id.bytes().all(|c|c.is_ascii_hexdigit()){return Err("WorkBuddy 账号标识无效".into());}
    Ok(crate::model::config_dir().join("credentials").join(format!("workbuddy-{id}.bin")))
}
fn save_session(id:&str,session:&Session)->Result<(),String>{
    let path=session_path(id)?;
    let bytes=serde_json::to_vec(session).map_err(|_|"登录会话无效")?;
    let encrypted=super::gemini::protect(&bytes,true)?;
    std::fs::create_dir_all(path.parent().unwrap()).and_then(|_|crate::model::atomic_write(&path,&encrypted)).map_err(|_|"无法保存 WorkBuddy 登录会话".into())
}
pub fn forget(account:&Account){
    if let Some(path)=account.slot.as_deref().and_then(|id|session_path(id).ok()){let _=std::fs::remove_file(path);}
}
const SUMMARY:&str="/billing/meter/get-user-resource-summary";
/// 只读签到活动状态（不是签到写接口 daily-checkin）。
const CHECKIN_STATUS:&str="/billing/meter/checkin-activity-status";
/// 只读 Buddy 旅行状态。
const BUDDY_INFO:&str="/activity/growth/buddy/info";
enum Failure { Transport, Expired, Message(String) }
impl Failure {
    fn message(self)->String{match self{Self::Transport=>"暂时无法连接 WorkBuddy 官网".into(),Self::Expired=>"官网登录已过期，请重新连接 WorkBuddy".into(),Self::Message(s)=>s}}
}
fn api(agent:&ureq::Agent,session:&Session,path:&str)->Result<Value,Failure>{
    let url=format!("{}{path}",session.origin);
    let post=path==SUMMARY || path==CHECKIN_STATUS;
    let mut req=agent.request(if post{"POST"}else{"GET"},&url)
        .set("User-Agent",&session.ua).set("Cookie",&session.cookie).set("Accept","application/json").set("X-Client-Platform","web");
    if let Some(auth)=&session.auth{
        req=req.set("Authorization",&format!("Bearer {}",auth.access_token)).set("X-User-Id",&auth.uid).set("X-Domain",&auth.domain);
    }
    let response=if post{req.set("Content-Type","application/json").send_string("{}")}else{req.call()}.map_err(|e|match e{
        ureq::Error::Status(401,_)=>Failure::Expired,
        ureq::Error::Status(code,_)=>Failure::Message(format!("WorkBuddy 官网返回 {code}，请稍后重试")),
        _=>Failure::Transport
    })?;
    serde_json::from_reader(response.into_reader().take(2*1024*1024)).map_err(|_|Failure::Message("WorkBuddy 官网返回了无效数据".into()))
}
fn verified(agent:&ureq::Agent,s:&Session,id:&str)->Result<Snapshot,Failure>{
    if let Some(auth)=&s.auth{
        if slot(&auth.uid)!=id{return Err(Failure::Message("WorkBuddy 授权账号不匹配".into()));}
        return parse(&api(agent,s,SUMMARY)?).map_err(Failure::Message);
    }
    let profile=api(agent,s,"/console/account")?;
    let uid=profile.pointer("/data/uid").and_then(Value::as_str).ok_or_else(||Failure::Message("官网未返回 WorkBuddy 账号信息".into()))?;
    if slot(uid)!=id || profile.pointer("/data/isCurrentOneIdEnterprise")==Some(&Value::Bool(true)){
        return Err(Failure::Message("官网账号与已绑定的个人账号不一致".into()));
    }
    parse(&api(agent,s,SUMMARY)?).map_err(Failure::Message)
}
fn query(agent:&ureq::Agent,s:&Session,id:&str)->Result<Snapshot,Failure>{
    if !valid_origin(&s.origin){return Err(Failure::Message("WorkBuddy 登录来源无效".into()));}
    with_transport_retry(agent,&s.origin,|agent|verified(agent,s,id))
}
fn with_transport_retry<T>(agent:&ureq::Agent,origin:&str,request:impl Fn(&ureq::Agent)->Result<T,Failure>)->Result<T,Failure>{
    let result=request(agent);
    if !matches!(result,Err(Failure::Transport)){return result;}
    // 仅在本地代理映射到基准测试地址且连接失败时重新解析；TLS 仍校验原官网域名。
    use std::net::{Ipv4Addr,SocketAddr,ToSocketAddrs};
    let host=origin.trim_start_matches("https://");
    let mapped=(host,443).to_socket_addrs().ok().is_some_and(|mut addresses|addresses.any(|a|matches!(a,SocketAddr::V4(v) if v.ip().octets()[0]==198 && matches!(v.ip().octets()[1],18|19))));
    if !mapped{return result;}
    let lookup=format!("https://dns.alidns.com/resolve?name={host}&type=A");
    let dns=agent.get(&lookup).call().map_err(|_|Failure::Transport)?;
    let data:Value=serde_json::from_reader(dns.into_reader().take(65536)).map_err(|_|Failure::Transport)?;
    let ips:Vec<_>=data["Answer"].as_array().into_iter().flatten().filter(|r|r["type"]==1).filter_map(|r|r["data"].as_str()?.parse::<Ipv4Addr>().ok()).map(|ip|SocketAddr::from((ip,443))).collect();
    if ips.is_empty(){return result;}
    let endpoint=format!("{host}:443");
    let direct=ureq::AgentBuilder::new().try_proxy_from_env(false).timeout(Duration::from_secs(12)).redirects(0)
        .resolver(move |name:&str|if name==endpoint{Ok(ips.clone())}else{Err(std::io::Error::other("官网地址不匹配"))}).build();
    request(&direct)
}
// 只读取客户端当前会话；未知加密格式交给独立官网登录，不改写客户端文件。
fn local_snapshot(agent:&ureq::Agent,expected:Option<&str>)->Result<(String,Snapshot),String>{
    let base=std::env::var_os("LOCALAPPDATA").ok_or("未找到本机用户目录")?;
    let path=std::path::PathBuf::from(base).join("CodeBuddyExtension/Data/Public/auth/workbuddy-desktop-ai.info");
    if path.with_extension("info.logged-out").exists(){return Err("WorkBuddy 客户端已退出登录".into());}
    let raw=std::fs::read(&path).map_err(|_|"未找到 WorkBuddy 客户端登录")?;
    let root:Value=serde_json::from_slice(&raw).map_err(|_|"无法读取 WorkBuddy 客户端登录")?;
    let uid=root.pointer("/account/uid").and_then(Value::as_str).ok_or("客户端尚未登录")?;
    let id=slot(uid);
    if expected.is_some_and(|s|s!=id){return Err("客户端当前账号与已绑定账号不同".into());}
    if root.pointer("/account/isCurrentOneIdEnterprise")==Some(&Value::Bool(true)){return Err("请使用 WorkBuddy 个人账号".into());}
    let token=root.pointer("/auth/accessToken").and_then(Value::as_str).filter(|s|!s.is_empty()).ok_or("客户端登录已加密，请通过官网连接")?;
    let domain=root.pointer("/auth/domain").and_then(Value::as_str).unwrap_or_default();
    let response=agent.post("https://www.codebuddy.cn/billing/meter/get-user-resource-summary")
        .set("Authorization",&format!("Bearer {token}")).set("X-User-Id",uid).set("X-Domain",domain)
        .set("Content-Type","application/json").send_string("{}").map_err(|_|"暂时无法使用客户端登录查询积分")?;
    let value:Value=serde_json::from_reader(response.into_reader().take(2*1024*1024)).map_err(|_|"客户端积分响应无效")?;
    Ok((id,parse(&value)?))
}
fn refresh_auth(agent:&ureq::Agent,session:&Session)->Result<Auth,Failure>{
    let auth=session.auth.as_ref().ok_or(Failure::Expired)?;
    let response=with_transport_retry(agent,&session.origin,|agent|{
        agent.post(&format!("{}/v2/plugin/auth/token/refresh",session.origin))
            .set("X-Refresh-Token",&auth.refresh_token).set("X-Auth-Refresh-Source","plugin")
            .set("X-Domain",&auth.domain).set("Content-Type","application/json").send_string("{}")
            .map_err(|e|match e{
                ureq::Error::Transport(_)=>Failure::Transport,
                ureq::Error::Status(401|403,_)=>Failure::Expired,
                _=>Failure::Message("WorkBuddy 登录服务暂不可用，请稍后重试".into()),
            })
    })?;
    let value:Value=serde_json::from_reader(response.into_reader().take(2*1024*1024)).map_err(|_|Failure::Message("WorkBuddy 刷新响应无效".into()))?;
    let mut next:Auth=serde_json::from_value(value["data"].clone()).map_err(|_|Failure::Message("WorkBuddy 授权已失效，请重新连接".into()))?;
    next.uid=auth.uid.clone();
    if next.refresh_token.is_empty(){next.refresh_token=auth.refresh_token.clone();}
    if next.domain.is_empty(){next.domain=auth.domain.clone();}
    if next.access_token.is_empty(){return Err(Failure::Message("WorkBuddy 未返回有效刷新凭据".into()));}
    Ok(next)
}
/// 依据基线文件文本与当前累计已用算出今日消耗。
/// 返回 (今日消耗, 需要写入的新基线)；同日返回 (差分, None)，跨天/首次返回 (0, Some(新基线))。
fn usage_diff(used:f64,baseline_text:Option<&str>,today:&str)->(f64,Option<String>){
    let parse_base=|text:&str|->Option<f64>{
        let mut it=text.trim().split_whitespace();
        match (it.next(),it.next()){
            (Some(d),Some(v)) if d==today=>Some(v.parse().unwrap_or(0.0)),
            _=>None,
        }
    };
    if let Some(base)=baseline_text.and_then(parse_base){
        return ((used-base).max(0.0),None);
    }
    (0.0,Some(format!("{today} {used}")))
}

/// 用本地每日基线把「周期累计已用」换算成「今日消耗」。
/// 基线文件按账号槽位隔离，跨天自动重置；只对官网累计已用做差分，签到/加量包不影响。
fn stamp_today_used(snapshot:&mut Snapshot,account:&Account){
    let Some(credits)=snapshot.credits.as_mut() else{return;};
    let Some(slot)=account.slot.as_deref() else{return;};
    let today=chrono::Local::now().format("%Y-%m-%d").to_string();
    let dir=super::super::model::config_dir();
    let file=dir.join(format!("wb-usage-{slot}.txt"));
    let text=std::fs::read_to_string(&file).ok();
    let (diff,new_base)=usage_diff(credits.used,text.as_deref(),&today);
    if let Some(line)=new_base{let _=super::super::model::atomic_write(&file,line.as_bytes());}
    credits.today_used=Some(diff);
}

pub fn fetch(agent:&ureq::Agent,account:&Account)->Result<Snapshot,(String,u64)>{
    let id=account.slot.as_deref().ok_or(("请连接 WorkBuddy 浏览器账号".into(),0))?;
    if let Ok((_,snapshot))=local_snapshot(agent,Some(id)){let mut s=snapshot;stamp_today_used(&mut s,account);return Ok(s);}
    let path=session_path(id).map_err(|e|(e,0))?;
    match std::fs::read(&path){
        Ok(bytes)=>{
            let raw=super::gemini::protect(&bytes,false).map_err(|e|(e,30))?;
            let mut session:Session=serde_json::from_slice(&raw).map_err(|_|("保存的 WorkBuddy 会话无效，请重新连接".into(),0))?;
            match query(agent,&session,id){
                Ok(mut snapshot)=>{stamp_today_used(&mut snapshot,account);return Ok(snapshot);},
                Err(Failure::Expired)=>{
                    if session.auth.as_ref().is_some_and(|a|!a.refresh_token.is_empty()){
                        match refresh_auth(agent,&session){
                            Ok(next)=>{
                                session.auth=Some(next);
                                // 刷新令牌可能轮换，先保存，再查询积分，避免网络中断丢失新令牌。
                                if std::fs::read(&path).ok().as_deref()==Some(bytes.as_slice()){
                                    save_session(id,&session).map_err(|e|(e,30))?;
                                }
                                let mut snap=query(agent,&session,id).map_err(|e|(e.message(),30))?;
                                stamp_today_used(&mut snap,account);
                                return Ok(snap);
                            },
                            Err(Failure::Expired)=>{},
                            Err(e)=>return Err((e.message(),30)),
                        }
                    }
                },
                Err(e)=>return Err((e.message(),30))
            }
        },
        Err(e) if e.kind()==std::io::ErrorKind::NotFound=>{},
        Err(_)=>return Err(("无法读取已保存的 WorkBuddy 会话".into(),30))
    }
    Err(("WorkBuddy 登录已过期或尚未连接，请点击重新连接".into(),60))
}

/// 为只读查询取一个可用会话：优先本机客户端 token，其次保存的浏览器授权会话。
/// 不主动写任何文件；过期会话不自动刷新（刷新属于写操作，交给正常积分刷新流程）。
fn readonly_session(agent:&ureq::Agent,account:&Account)->Result<Session,Failure>{
    let id=account.slot.as_deref().ok_or(Failure::Message("请连接 WorkBuddy 账号".into()))?;
    // 本机客户端会话：直接构造，等同 local_snapshot 的鉴权头来源。
    if let Some(base)=std::env::var_os("LOCALAPPDATA") {
        let path=std::path::PathBuf::from(base).join("CodeBuddyExtension/Data/Public/auth/workbuddy-desktop-ai.info");
        if !path.with_extension("info.logged-out").exists() {
            if let Ok(raw)=std::fs::read(&path){
                if let Ok(root)=serde_json::from_slice::<Value>(&raw){
                    let uid=root.pointer("/account/uid").and_then(Value::as_str).unwrap_or_default();
                    if !uid.is_empty() && slot(uid)==id
                        && root.pointer("/account/isCurrentOneIdEnterprise")!=Some(&Value::Bool(true)){
                        if let Some(token)=root.pointer("/auth/accessToken").and_then(Value::as_str).filter(|s|!s.is_empty()){
                            return Ok(Session{
                                origin:"https://www.codebuddy.cn".into(),
                                ua:String::new(),cookie:String::new(),
                                auth:Some(Auth{access_token:token.into(),refresh_token:String::new(),
                                    domain:root.pointer("/auth/domain").and_then(Value::as_str).unwrap_or_default().into(),uid:uid.into()}),
                            });
                        }
                    }
                }
            }
        }
    }
    // 保存的浏览器授权会话。
    let path=session_path(id).map_err(Failure::Message)?;
    let bytes=std::fs::read(&path).map_err(|_|Failure::Message("请连接 WorkBuddy 账号".into()))?;
    let raw=super::gemini::protect(&bytes,false).map_err(|_|Failure::Message("会话无效".into()))?;
    let mut session:Session=serde_json::from_slice(&raw).map_err(|_|Failure::Message("会话无效".into()))?;
    if !valid_origin(&session.origin){return Err(Failure::Message("WorkBuddy 登录来源无效".into()));}
    // 校验绑定账号一致。
    if let Some(auth)=&session.auth{ if slot(&auth.uid)!=id{return Err(Failure::Message("账号不匹配".into()));} }
    else { let _=verified(agent,&session,id).map_err(|_|Failure::Message("账号不匹配".into()))?; }
    Ok(session)
}

/// 只读拉取签到状态与 Buddy 旅行状态。任何失败都返回 None，绝不影响积分主体，也绝不触发写接口。
pub fn fetch_extras(agent:&ureq::Agent,account:&Account)->(Option<Checkin>,Option<Buddy>){
    let session=match readonly_session(agent,account){Ok(s)=>s,Err(_)=>return (None,None)};
    let checkin=with_transport_retry(agent,&session.origin,|a|api(a,&session,CHECKIN_STATUS).map_err(|e|match e{
        Failure::Transport=>Failure::Transport,other=>other}))
        .ok().and_then(|v|parse_checkin(&v));
    let buddy=with_transport_retry(agent,&session.origin,|a|api(a,&session,BUDDY_INFO))
        .ok().and_then(|v|parse_buddy(&v));
    (checkin,buddy)
}

#[cfg(windows)]
#[path="workbuddy_login.rs"]
mod login;

pub struct Connected {pub slot:String,pub label:String,pub snapshot:Snapshot}
pub struct Connect {rx:mpsc::Receiver<Result<Connected,String>>,cancel:std::sync::Arc<std::sync::atomic::AtomicBool>}
impl Drop for Connect {fn drop(&mut self){self.cancel.store(true,std::sync::atomic::Ordering::Relaxed);}}
impl Connect {
    pub fn start(alias:String,expected:Option<String>)->Self{
        let(tx,rx)=mpsc::channel();
        let cancel=std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let worker_cancel=cancel.clone();
        std::thread::spawn(move||{let result=(||{
            let local=local_snapshot(&super::http_agent(),expected.as_deref());
            #[cfg(windows)]
            let (slot,snapshot)=match local{
                Ok(result)=>result,
                Err(_)=>login::connect(expected.as_deref(),worker_cancel)?,
            };
            #[cfg(not(windows))]
            let (slot,snapshot):(String,Snapshot)=return Err("WorkBuddy 登录暂仅支持 Windows".into());
            Ok(Connected{slot,label:if alias.trim().is_empty(){"WorkBuddy".into()}else{alias.trim().into()},snapshot})
        })();let _=tx.send(result);});Self{rx,cancel}
    }
    pub fn poll(&self)->Option<Result<Connected,String>>{self.rx.try_recv().ok()}
}
#[cfg(test)]mod tests{
    use super::*;use serde_json::json;
    #[test]
    fn workbuddy_old_cookie_sessions_remain_readable(){
        let session:Session=serde_json::from_value(json!({"origin":"https://www.codebuddy.cn","ua":"test","cookie":"session=test"})).unwrap();
        assert!(session.auth.is_none());
        assert_eq!(session.cookie,"session=test");
    }
    #[test]
    #[ignore="手动验证默认浏览器官网登录，需用户完成登录"]
    fn workbuddy_login_without_extension(){
        let config=super::super::Config::load();
        let expected=config.accounts.iter().find(|a|a.enabled&&a.provider==super::super::Provider::WorkBuddy).and_then(|a|a.slot.as_deref());
        let cancel=std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let result=if let Ok(state)=std::env::var("DAOZAI_TEST_WORKBUDDY_STATE"){
            login::wait_for_login(&super::super::http_agent(),&state,expected,cancel)
        }else{login::connect(expected,cancel)};
        let (id,snapshot)=result.expect("官网登录");
        assert!(snapshot.credits.is_some());
        let bytes=std::fs::read(session_path(&id).unwrap()).unwrap();
        let session:Session=serde_json::from_slice(&super::super::gemini::protect(&bytes,false).unwrap()).unwrap();
        assert!(query(&super::super::http_agent(),&session,&id).map_err(Failure::message).unwrap().credits.is_some());
    }
    #[test]
    #[ignore="手动验证官网登录续期并保存新会话"]
    fn workbuddy_refresh_saved_login(){
        let config=super::super::Config::load();
        let a=config.accounts.iter().find(|a|a.enabled&&a.provider==super::super::Provider::WorkBuddy).unwrap();
        let id=a.slot.as_deref().unwrap();
        let bytes=std::fs::read(session_path(id).unwrap()).unwrap();
        let mut session:Session=serde_json::from_slice(&super::super::gemini::protect(&bytes,false).unwrap()).unwrap();
        let agent=super::super::http_agent();
        session.auth=Some(refresh_auth(&agent,&session).map_err(Failure::message).unwrap());
        save_session(id,&session).unwrap();
        assert!(fetch(&agent,a).unwrap().credits.is_some());
    }
    #[test]
    #[ignore="只使用已保存的官网会话验证积分，不连接浏览器"]
    fn workbuddy_saved_session_without_browser(){
        let config=super::super::Config::load();
        let a=config.accounts.iter().find(|a|a.enabled&&a.provider==super::super::Provider::WorkBuddy).unwrap();
        let id=a.slot.as_deref().unwrap();
        let bytes=std::fs::read(session_path(id).unwrap()).unwrap();
        let s:Session=serde_json::from_slice(&super::super::gemini::protect(&bytes,false).unwrap()).unwrap();
        let snapshot=query(&super::super::http_agent(),&s,id).map_err(Failure::message).unwrap();
        assert!(snapshot.credits.is_some());
    }
    #[test]fn usage_diff_tracks_same_day_and_resets_across_days(){
        // 首次：无基线 -> 今日消耗 0，并写入新基线
        let (d,base)=usage_diff(100.0,None,"2026-11-28");
        assert_eq!(d,0.0);assert_eq!(base.as_deref(),Some("2026-11-28 100"));
        // 同日累计已用增加 -> 差值为消耗
        let (d,base)=usage_diff(137.5,Some("2026-11-28 100"),"2026-11-28");
        assert_eq!(d,37.5);assert!(base.is_none());
        // 累计已用回退（周期重置）不为负
        assert_eq!(usage_diff(50.0,Some("2026-11-28 100"),"2026-11-28").0,0.0);
        // 跨天 -> 重置基线
        let (d,base)=usage_diff(200.0,Some("2026-11-27 180"),"2026-11-28");
        assert_eq!(d,0.0);assert_eq!(base.as_deref(),Some("2026-11-28 200"));
    }
    #[test]fn parse_accumulates_cycle_used(){
        let s=parse(&json!({"code":0,"data":{"Packages":[
            {"PackageCode":"a","CycleRemainCapacity":"100","CycleUsedCapacity":"40"},
            {"PackageCode":"b","CycleRemainCapacity":"50","CycleUsedCapacity":"10.5"}]}})).unwrap();
        let c=s.credits.unwrap();assert_eq!(c.remaining,150.0);assert_eq!(c.used,50.5);assert!(c.today_used.is_none());
    }
    #[test]fn workbuddy_sums_valid_packages_and_rejects_missing_balance(){
        let s=parse(&json!({"code":0,"data":{"Packages":[{"PackageCode":"base","CycleRemainCapacity":"1200"},{"PackageCode":"gift","CycleRemainCapacity":80}]}})).unwrap();let c=s.credits.unwrap();assert_eq!(c.remaining,1280.0);assert_eq!(c.compact(),"1.28k");assert_eq!(c.full(),"1,280");
        for v in [json!({"code":0}),json!({"code":401}),json!({"code":0,"data":{"Packages":[{}]}}),json!({"code":0,"data":{"Packages":[{"CycleRemainCapacity":-1}]}})]{assert!(parse(&v).is_err());}
        assert_eq!(parse(&json!({"code":0,"data":{"Packages":[]}})).unwrap().credits.unwrap().remaining,0.0);
    }
    #[test]fn checkin_status_parses_fields_and_rejects_errors(){
        let c=parse_checkin(&json!({"code":0,"data":{"active":true,"today_checked_in":false,"streak_days":4,"daily_credit":100,"today_credit":0,"is_streak_day":false,"next_streak_day":7,"checkin_dates":["2026-11-20","2026-11-21"],"activity_name":"Buddy 加油站"}})).unwrap();
        assert!(c.active && !c.today_checked_in);assert_eq!(c.streak_days,4);assert_eq!(c.daily_credit,100.0);assert_eq!(c.next_streak_day,7);assert_eq!(c.checkin_dates.len(),2);assert_eq!(c.activity_name,"Buddy 加油站");
        assert!(parse_checkin(&json!({"code":401})).is_none());
        assert!(parse_checkin(&json!({"code":0})).is_none());
    }
    #[test]fn buddy_status_parses_flat_and_nested_travel(){
        let flat=parse_buddy(&json!({"code":0,"data":{"name":"暴富喵","rarity":"UR","status":"claimable","can_claim":true,"end_time":1764000000}})).unwrap();
        assert_eq!(flat.name,"暴富喵");assert_eq!(flat.rarity,"UR");assert!(flat.claimable && !flat.traveling);assert_eq!(flat.return_at,1764000000);
        let nested=parse_buddy(&json!({"code":0,"data":{"name":"拿铁喵","travel":{"traveling":true,"status":"traveling","back_at":1764003600}}})).unwrap();
        assert!(nested.traveling && !nested.claimable);assert_eq!(nested.return_at,1764003600);
        assert!(parse_buddy(&json!({"code":0})).is_none());
    }
}
