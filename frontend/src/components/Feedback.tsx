export function Skeleton({label='Загружаем данные…'}:{label?:string}){
 return <div className="lyra-skeleton" role="status"><span className="secondary">{label}</span><span aria-hidden="true"/><span aria-hidden="true"/><span aria-hidden="true"/></div>;
}
export function Feedback({message,error=false}:{message:string;error?:boolean}){
 return <p className={error?'settings-feedback':'secondary'} data-error={error||undefined} role={error?'alert':'status'}>{message}</p>;
}
