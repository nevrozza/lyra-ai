import { Journal } from './Journal';
import { ResizableColumns } from '../components/ResizableColumns';
import { Skills } from './Skills';
import { McpServers } from './McpServers';
export function Tools(){return <ResizableColumns name="tools" className="compute-tools-layout" label="Ширина панелей инструментов" left={<Journal/>} right={<><McpServers/><Skills/></>}/>;}
