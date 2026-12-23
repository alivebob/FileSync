// Windows Portable Devices and the shell folder dialog. All interfaces stay
// on their creating thread. Rust owns the strings after each callback returns.
#define NOMINMAX
#include <windows.h>
#include <shobjidl.h>
#include <shlobj.h>
#include <portabledeviceapi.h>
#include <portabledevice.h>
#include <wrl/client.h>
#include <string>
#include <vector>
#include <algorithm>
#include <memory>
using Microsoft::WRL::ComPtr;
using W = const wchar_t*;
using Row = bool (*)(void*,W,W,int,UINT64,UINT64,UINT64);
using Tick = bool (*)(void*);
#define TRY(expr) do { HRESULT hr_=(expr); if(FAILED(hr_)) return hr_; } while(0)
struct Text {
    PWSTR p=nullptr;
    ~Text(){CoTaskMemFree(p);}
};
struct Device {
    ComPtr<IPortableDevice> device;
    ComPtr<IPortableDeviceContent> content;
    ComPtr<IPortableDeviceProperties> props;
    ComPtr<IPortableDeviceKeyCollection> keys;
};
extern "C" HRESULT apartment(bool dialog){
    return CoInitializeEx(nullptr,dialog?COINIT_APARTMENTTHREADED:COINIT_MULTITHREADED);
}
extern "C" void uninit(){CoUninitialize();}
extern "C" HRESULT pick_path(HWND owner, Row row,void* ctx){
    ComPtr<IFileOpenDialog> dlg;
    TRY(CoCreateInstance(CLSID_FileOpenDialog,nullptr,CLSCTX_INPROC_SERVER,IID_PPV_ARGS(&dlg)));
    DWORD options=0;
    TRY(dlg->GetOptions(&options));
    TRY(dlg->SetOptions((options | FOS_PICKFOLDERS | FOS_ALLNONSTORAGEITEMS | FOS_DONTADDTORECENT) & ~(FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST)));
    ComPtr<IShellItem> pc;
    if(SUCCEEDED(SHGetKnownFolderItem(FOLDERID_ComputerFolder,KF_FLAG_DEFAULT,nullptr,IID_PPV_ARGS(&pc))))dlg->SetDefaultFolder(pc.Get());
    if(!row)return S_OK; // test the actual dialog options without displaying it
    auto status=dlg->Show(owner);
    if(status==HRESULT_FROM_WIN32(ERROR_CANCELLED))return S_FALSE;
    TRY(status);
    ComPtr<IShellItem> item;
    TRY(dlg->GetResult(&item));
    Text local;
    if(SUCCEEDED(item->GetDisplayName(SIGDN_FILESYSPATH,&local.p)) && local.p && *local.p){
        row(ctx,local.p,L"",0,0,0,0);
        return S_OK;
    }
    // Keep the parsing name of each ancestor to match the PnP device ID.
    while(item){
        Text parse,label;
        TRY(item->GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING,&parse.p));
        TRY(item->GetDisplayName(SIGDN_NORMALDISPLAY,&label.p));
        row(ctx,parse.p,label.p,1,0,0,0);
        ComPtr<IShellItem> parent;
        if(FAILED(item->GetParent(&parent))) break;
        item=parent;
    }
    return S_OK;
}
extern "C" HRESULT dialog_probe(){return pick_path(nullptr,nullptr,nullptr);}
extern "C" HRESULT devices(Row row,void* ctx){
    ComPtr<IPortableDeviceManager> m;
    TRY(CoCreateInstance(CLSID_PortableDeviceManager,nullptr,CLSCTX_INPROC_SERVER,IID_PPV_ARGS(&m)));
    DWORD n=0;
    TRY(m->GetDevices(nullptr,&n));
    if(!n)return S_OK;
    std::vector<PWSTR> ids(n,nullptr);
    auto hr=m->GetDevices(ids.data(),&n);
    for(auto id:ids){
        if(!id)continue;
        DWORD len=0;
        m->GetDeviceFriendlyName(id,nullptr,&len);
        std::vector<wchar_t> name(len+1,0);
        if(len)m->GetDeviceFriendlyName(id,name.data(),&len);
        row(ctx,id,name[0]?name.data():L"USB",1,0,0,0);
        CoTaskMemFree(id);
    }
    return hr;
}
extern "C" HRESULT connect_wpd(W id,bool writable,Device** result){
    auto d=std::make_unique<Device>();
    ComPtr<IPortableDeviceValues> client;
    TRY(CoCreateInstance(CLSID_PortableDeviceValues,nullptr,CLSCTX_INPROC_SERVER,IID_PPV_ARGS(&client)));
    TRY(client->SetStringValue(WPD_CLIENT_NAME,L"FileSync"));
    TRY(client->SetUnsignedIntegerValue(WPD_CLIENT_DESIRED_ACCESS,writable?(GENERIC_READ|GENERIC_WRITE):GENERIC_READ));
    TRY(CoCreateInstance(CLSID_PortableDeviceFTM,nullptr,CLSCTX_INPROC_SERVER,IID_PPV_ARGS(&d->device)));
    TRY(d->device->Open(id,client.Get()));
    TRY(d->device->Content(&d->content));
    TRY(d->content->Properties(&d->props));
    TRY(CoCreateInstance(CLSID_PortableDeviceKeyCollection,nullptr,CLSCTX_INPROC_SERVER,IID_PPV_ARGS(&d->keys)));
    for(auto k:{WPD_OBJECT_NAME,WPD_OBJECT_ORIGINAL_FILE_NAME,WPD_OBJECT_CONTENT_TYPE,WPD_OBJECT_SIZE,WPD_OBJECT_DATE_MODIFIED,WPD_OBJECT_DATE_CREATED,WPD_FUNCTIONAL_OBJECT_CATEGORY})
        TRY(d->keys->Add(k));
    *result=d.release();
    return S_OK;
}
using ProfileCallback = void (*)(void*,W,W,W,bool);
extern "C" HRESULT device_profile(Device* d,ProfileCallback receive,void* ctx){
    ComPtr<IPortableDeviceKeyCollection> keys;
    TRY(CoCreateInstance(CLSID_PortableDeviceKeyCollection,nullptr,CLSCTX_INPROC_SERVER,IID_PPV_ARGS(&keys)));
    for(auto k:{WPD_DEVICE_MANUFACTURER,WPD_DEVICE_MODEL,WPD_DEVICE_PROTOCOL,WPD_DEVICE_TYPE})
        TRY(keys->Add(k));
    ComPtr<IPortableDeviceValues> p;
    TRY(d->props->GetValues(WPD_DEVICE_OBJECT_ID,keys.Get(),&p));
    Text maker,model,protocol;
    DWORD type=0;
    p->GetStringValue(WPD_DEVICE_MANUFACTURER,&maker.p);
    p->GetStringValue(WPD_DEVICE_MODEL,&model.p);
    p->GetStringValue(WPD_DEVICE_PROTOCOL,&protocol.p);
    p->GetUnsignedIntegerValue(WPD_DEVICE_TYPE,&type);
    receive(ctx,maker.p,model.p,protocol.p,type==WPD_DEVICE_TYPE_PHONE);
    return S_OK;
}
extern "C" void disconnect_wpd(Device* d){delete d;}
static UINT64 timestamp(IPortableDeviceValues* p,REFPROPERTYKEY k){
    PROPVARIANT v={};
    FILETIME t={};
    if(SUCCEEDED(p->GetValue(k,&v))){
        if(v.vt==VT_DATE){
            SYSTEMTIME st={};
            FILETIME local={};
            if(VariantTimeToSystemTime(v.date,&st)&&SystemTimeToFileTime(&st,&local))
                LocalFileTimeToFileTime(&local,&t);
        } else if(v.vt==VT_FILETIME)t=v.filetime;
    }
    PropVariantClear(&v);
    return (UINT64(t.dwHighDateTime)<<32)|t.dwLowDateTime;
}
extern "C" HRESULT children(Device* d,W parent,Row row,void* ctx){
    ComPtr<IEnumPortableDeviceObjectIDs> it;
    TRY(d->content->EnumObjects(0,parent,nullptr,&it));
    while(true){
        Text id;
        ULONG n=0;
        TRY(it->Next(1,&id.p,&n));
        if(!n)break;
        Text name;
        auto readEntry=[&]()->HRESULT{
        ComPtr<IPortableDeviceValues> p;
        TRY(d->props->GetValues(id.p,d->keys.Get(),&p));
        GUID type={};
        TRY(p->GetGuidValue(WPD_OBJECT_CONTENT_TYPE,&type));
        bool folder=type==WPD_CONTENT_TYPE_FOLDER;
        if(type==WPD_CONTENT_TYPE_FUNCTIONAL_OBJECT){
            GUID category={};
            if(FAILED(p->GetGuidValue(WPD_FUNCTIONAL_OBJECT_CATEGORY,&category)) || category!=WPD_FUNCTIONAL_CATEGORY_STORAGE)return S_FALSE;
            folder=true;
        }
        if(FAILED(p->GetStringValue(WPD_OBJECT_ORIGINAL_FILE_NAME,&name.p))||!name.p||!*name.p){
            CoTaskMemFree(name.p);name.p=nullptr;
            TRY(p->GetStringValue(WPD_OBJECT_NAME,&name.p));
        }
        UINT64 size=0;
        if(!folder)TRY(p->GetUnsignedLargeIntegerValue(WPD_OBJECT_SIZE,&size));
        if(!row(ctx,id.p,name.p,folder,size,timestamp(p.Get(),WPD_OBJECT_DATE_MODIFIED),timestamp(p.Get(),WPD_OBJECT_DATE_CREATED)))return E_ABORT;
        return S_OK;
        };
        HRESULT status=readEntry();
        if(status==E_ABORT)return status;
        if(FAILED(status)&&!row(ctx,id.p,name.p,-1,static_cast<DWORD>(status),0,0))return E_ABORT;
    }
    return S_OK;
}
extern "C" HRESULT create_wpd(Device* d,W parent,W name,HANDLE file,UINT64 size,Row row,Tick tick,void* ctx){
    ComPtr<IPortableDeviceValues> p;
    TRY(CoCreateInstance(CLSID_PortableDeviceValues,nullptr,CLSCTX_INPROC_SERVER,IID_PPV_ARGS(&p)));
    TRY(p->SetStringValue(WPD_OBJECT_PARENT_ID,parent));
    TRY(p->SetStringValue(WPD_OBJECT_NAME,name));
    TRY(p->SetStringValue(WPD_OBJECT_ORIGINAL_FILE_NAME,name));
    TRY(p->SetGuidValue(WPD_OBJECT_CONTENT_TYPE,file?WPD_CONTENT_TYPE_GENERIC_FILE:WPD_CONTENT_TYPE_FOLDER));
    Text id;
    if(!file){
        TRY(d->content->CreateObjectWithPropertiesOnly(p.Get(),&id.p));
    }else{
        TRY(p->SetUnsignedLargeIntegerValue(WPD_OBJECT_SIZE,size));
        TRY(p->SetGuidValue(WPD_OBJECT_FORMAT,WPD_OBJECT_FORMAT_UNSPECIFIED));
        ComPtr<IStream> stream;
        DWORD chunk=0;
        TRY(d->content->CreateObjectWithPropertiesAndData(p.Get(),&stream,&chunk,nullptr));
        ComPtr<IPortableDeviceDataStream> data;
        TRY(stream.As(&data));
        std::vector<BYTE> buf(chunk && chunk<=1048576?chunk:65536);
        while(size){
            if(!tick(ctx)){stream->Revert();return E_ABORT;}
            DWORD n=0,wrote=0;
            if(!ReadFile(file,buf.data(),DWORD(std::min<UINT64>(buf.size(),size)),&n,nullptr))return HRESULT_FROM_WIN32(GetLastError());
            if(!n)return STG_E_READFAULT;
            TRY(stream->Write(buf.data(),n,&wrote));
            if(wrote!=n)return STG_E_WRITEFAULT;
            size-=n;
        }
        TRY(stream->Commit(STGC_DEFAULT));
        TRY(data->GetObjectID(&id.p));
    }
    row(ctx,id.p,name,!file,0,0,0);
    return S_OK;
}
extern "C" HRESULT download_wpd(Device* d,W id,HANDLE file,Tick tick,void* ctx,void (*observe)(void*,const BYTE*,ULONG)){
    ComPtr<IPortableDeviceResources> res;
    TRY(d->content->Transfer(&res));
    ComPtr<IStream> stream;
    DWORD chunk=0;
    TRY(res->GetStream(id,WPD_RESOURCE_DEFAULT,STGM_READ,&chunk,&stream));
    std::vector<BYTE> buf(chunk && chunk<=1048576?chunk:65536);
    while(true){
        if(!tick(ctx))return E_ABORT;
        ULONG n=0,wrote=0;
        TRY(stream->Read(buf.data(),ULONG(buf.size()),&n));
        if(!n)break;
        observe(ctx,buf.data(),n);
        if(!WriteFile(file,buf.data(),n,&wrote,nullptr))return HRESULT_FROM_WIN32(GetLastError());
        if(n!=wrote)return STG_E_WRITEFAULT;
    }
    return S_OK;
}
